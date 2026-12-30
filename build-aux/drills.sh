#!/bin/sh
# The drills `make drills` runs, each in a headless launch of its own (build-aux/headless.sh) that
# fails, saying what went wrong, unless it printed the `bench …` line it has to.
# `install_bench_hooks` (apps/gtk/src/bench/mod.rs) says what each `VIOLETEAR_BENCH_*` value
# exercises.
#
# Usage: build-aux/drills.sh <violetear binary> <generated library> [drill…]
# Without drill names it runs every `drill_*` function below, in order. A drill never opens the
# generated library itself, only a copy of it in the launch's scratch directory under /tmp or the
# empty library there, and the shell and remote drills run the violetear-cli beside the app.
set -eu
violetear=$1 library=$2
shift 2
repo=$(cd "$(dirname "$0")/.." && pwd)

# expect <pattern> <failure> <command…>: shows what the command prints and fails, saying
# <failure> and its exit status, 124 being the time limit's, unless it exits 0 having printed a
# line starting <pattern>, a grep regex. The output is kept first, since a pipe into grep would
# hide the command's own exit status.
expect() {
	pattern=$1 failure=$2 status=0
	shift 2
	out=$("$@") || status=$?
	echo "$out"
	if [ $status != 0 ] || ! echo "$out" | grep -q "^$pattern"; then
		echo "drills: $failure (exit status $status)"
		return 1
	fi
}

# The launches below run in a `sh -c` of their own, without this script's `set -e`, so a step that
# may fail, as ending a holder already gone does, fails the launch only where it says so.

# on_copy [VAR=value…]: a launch on a scratch copy of the generated library, made in the launch's
# own scratch directory under /tmp, which only its shell can name. It ends after 60 s, or after the
# seconds LIMIT names for a drill that comes close to those on a busy machine.
on_copy() {
	env "$@" sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && exec timeout "${LIMIT:-60}" "$1" "$HEADLESS_DIR/copy"' \
		"$library" "$violetear"
}

# on_file <rel> [VAR=value…]: a launch on the photo at <rel> of a scratch copy, which opens it in
# a window with no library.
on_file() {
	rel=$1
	shift
	env "$@" sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && exec timeout 60 "$1" "$HEADLESS_DIR/copy/$2"' \
		"$library" "$violetear" "$rel"
}

# on_bulk [VAR=value…]: a launch on a scratch copy holding 3000 more photos, hard links of one JPEG
# in a folder of their own, which the grid drill jumps into the middle of and the palette drill
# finds a photo among. LIMIT is as on_copy's.
on_bulk() {
	env "$@" sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && mkdir "$HEADLESS_DIR/copy/Bulk" && \
		for i in $(seq 1000 3999); do ln "$HEADLESS_DIR/copy/2025/2025-08 Alps/IMG_0105.JPG" "$HEADLESS_DIR/copy/Bulk/IMG_$i.JPG"; done && \
		exec timeout "${LIMIT:-60}" "$1" "$HEADLESS_DIR/copy"' "$library" "$violetear"
}

# import_twice: a card in the launch's scratch directory, the generated library's Alps JPEGs under
# DCIM/100CANON as a camera files them, imported twice into the scratch directory's empty library,
# so the second import finds every photo there already.
import_twice() {
	sh -c 'mkdir -p "$HEADLESS_DIR/card/DCIM/100CANON" && \
		cp "$0/2025/2025-08 Alps/"*.JPG "$HEADLESS_DIR/card/DCIM/100CANON/" && \
		for run in 1 2; do VIOLETEAR_BENCH_IMPORT="$HEADLESS_DIR/card" timeout 60 "$1" "$HEADLESS_DIR/library" || exit 1; done' \
		"$library" "$violetear"
}

# import_close <VAR>: the same card imported into the scratch directory's empty library by the
# drill VAR, which closes the window or the dialog during the run and answers its question with
# Stop.
import_close() {
	sh -c 'mkdir -p "$HEADLESS_DIR/card/DCIM/100CANON" && \
		cp "$0/2025/2025-08 Alps/"*.JPG "$HEADLESS_DIR/card/DCIM/100CANON/" && \
		exec env "$2=$HEADLESS_DIR/card" timeout 60 "$1" "$HEADLESS_DIR/library"' \
		"$library" "$violetear" "$1"
}

# on_clip [VAR=value…]: a launch on a scratch copy whose first video is a real clip of ten seconds,
# the first of them black, H.264 with silent Opus in MP4, or a line saying the video drill is
# skipped where GStreamer cannot encode one. Its sound goes to a fake sink, never to the user's sound server.
on_clip() {
	env "$@" GST_PLUGIN_FEATURE_RANK=fakeaudiosink:MAX sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && \
		{ gst-launch-1.0 -q concat name=shots ! x264enc key-int-max=30 ! mux. \
			videotestsrc pattern=black num-buffers=30 ! video/x-raw,format=I420,width=640,height=360 ! shots. \
			videotestsrc num-buffers=270 ! video/x-raw,format=I420,width=640,height=360 ! shots. \
			audiotestsrc wave=silence samplesperbuffer=960 num-buffers=500 ! opusenc ! mux. \
			mp4mux name=mux ! filesink location="$HEADLESS_DIR/copy/2026/2026-01 Family/PXL_20260101_150300000.mp4" \
			>/dev/null 2>&1 || { echo "bench video skipped: gst-launch-1.0 cannot encode H.264 and Opus into MP4 here"; exit 0; }; } && \
		exec timeout 60 "$1" "$HEADLESS_DIR/copy"' "$library" "$violetear"
}

# on_shell: three launches on one scratch copy and state, a held shell's run, its reattach and its
# start again after the holder ended before the third as a reboot ends it, with bash on a scratch
# HOME, so the shell reads no rc file of the user's and writes no history of theirs. The trap ends
# the holder by its lock in the launch's own VIOLETEAR_HOLD_DIR, whatever the drill did.
on_shell() {
	sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && mkdir -p "$HEADLESS_DIR/home" && \
		trap "fuser -k \"${VIOLETEAR_HOLD_DIR:?}/hold-1.lock\" >/dev/null 2>&1" EXIT && \
		for step in open back lost; do \
			[ $step != lost ] || fuser -k "${VIOLETEAR_HOLD_DIR:?}/hold-1.lock" >/dev/null 2>&1; \
			VIOLETEAR_BENCH_SHELL=$step SHELL=/bin/bash HOME="$HEADLESS_DIR/home" timeout 60 "$1" "$HEADLESS_DIR/copy" || exit 1; \
		done' "$library" "$violetear"
}

# off_shell: the window closed and a library opened over shells of no library, which end with
# either, once with violetear-cli beside the app and once without, whose shells no holder holds.
# Each starts on a config that names no library to open again. The last line counts the shells left
# held and the times the closing window asked, as it does over a program and not at a prompt.
off_shell() {
	sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && mkdir -p "$HEADLESS_DIR/home" "$HEADLESS_DIR/alone" && \
		cp "$1" "$HEADLESS_DIR/alone/violetear" && \
		trap "fuser -k \"${VIOLETEAR_HOLD_DIR:?}/hold-1.lock\" >/dev/null 2>&1" EXIT && \
		for app in "$1" "$HEADLESS_DIR/alone/violetear"; do rm -rf "${XDG_CONFIG_HOME:?}/violetear"; for step in quit idle leave; do \
			VIOLETEAR_BENCH_SHELL=$step SHELL=/bin/bash HOME="$HEADLESS_DIR/home" timeout 60 "$app" >>"$HEADLESS_DIR/all" || { cat "$HEADLESS_DIR/all"; exit 1; }; \
		done; done; cat "$HEADLESS_DIR/all"; \
		sleep 1.5; echo "bench shell left held=$("$(dirname "$1")/violetear-cli" held | wc -l) asked=$(grep -c "closing Close Window? This ends sleep 30" "$HEADLESS_DIR/all")"' \
		"$library" "$violetear"
}

# two_windows: two processes on one scratch copy and state, the second on a bus of its own, as the
# single-instance app would open its library in the first, and a shell held for the library before
# either, which the first lists and never shows.
two_windows() {
	sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && mkdir -p "$HEADLESS_DIR/home" && \
		trap "fuser -k \"${VIOLETEAR_HOLD_DIR:?}/hold-1.lock\" >/dev/null 2>&1" EXIT && \
		export SHELL=/bin/bash HOME="$HEADLESS_DIR/home" && \
		"$(dirname "$1")/violetear-cli" attach --owner "$HEADLESS_DIR/copy" 00000000000000aa </dev/null >/dev/null && \
		{ VIOLETEAR_BENCH_SHELL=shows timeout 60 "$1" "$HEADLESS_DIR/copy" & } && \
		for i in $(seq 300); do [ -e "$HEADLESS_DIR/shown" ] && break; sleep 0.1; done; \
		VIOLETEAR_BENCH_SHELL=beside dbus-run-session --config-file="$2/build-aux/headless-bus.conf" -- \
			timeout 60 "$1" "$HEADLESS_DIR/copy" && touch "$HEADLESS_DIR/left" && wait' \
		"$library" "$violetear" "$repo"
}

# holds_apart: a shell held in this launch's scratch, which stands in for the user's, and a second
# headless launch started beside it, which may neither list it nor end it and holds a shell of its
# own. A socket path too long for a unix socket would leave that one unheld.
holds_apart() {
	cli=$(dirname "$violetear")/violetear-cli
	export SHELL=/bin/sh HOME="$HEADLESS_DIR"
	"$cli" attach users </dev/null >/dev/null
	inside=$("$repo/build-aux/headless.sh" sh -c 'seen=$("$0" held | wc -l); "$0" kill users; \
		"$0" attach own </dev/null >/dev/null; echo "seen=$seen own=$("$0" held | wc -l)"; "$0" kill own' "$cli")
	sleep 2 # longer than a kill's grace
	echo "bench holds-apart $inside kept=$("$cli" held | wc -l)"
	"$cli" kill users
}

# elsewhere <VAR>: a launch that names no library on its command line, with the variable VAR
# naming a scratch copy of the generated library, which the drill opens itself as a library
# elsewhere.
elsewhere() {
	sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && exec env "$1=$HEADLESS_DIR/copy" timeout 60 "$2"' \
		"$library" "$1" "$violetear"
}

drill_smoke() {
	expect 'bench smoke first-frame [0-9]' "no first frame from the smoke drill" \
		env VIOLETEAR_BENCH_SMOKE=1 timeout 60 "$violetear"
}

drill_walk() {
	expect 'bench smoke walked [0-9]' "the walk of the library named on the command line never landed" \
		env VIOLETEAR_BENCH_SMOKE=1 sh -c 'exec timeout 60 "$0" "$HEADLESS_DIR/library"' "$violetear"
}

drill_prefs() {
	expect 'bench prefs open [0-9]' "Preferences never opened" \
		env VIOLETEAR_BENCH_PREFS=1 timeout 60 "$violetear"
}

drill_content() {
	expect 'bench content quitting' "Search by Content never downloaded its model in both windows' rows, or never stopped, failed or came on as it should, or left half a file as the app quit" \
		env VIOLETEAR_BENCH_CONTENT=1 sh -c 'timeout 60 "$0" "$HEADLESS_DIR/library" && \
			test -z "$(find "$HEADLESS_DIR/cache" -name "*.part")"' "$violetear"
}

drill_shows() {
	expect 'bench shows preferences' "a search by content was not offered or found the photos in another order than the closest first, or a photo that landed never came into it or closed an opened stack, or an empty page never said why or said it too soon" \
		on_copy VIOLETEAR_BENCH_SHOWS=1
}

drill_tags() {
	expect 'bench tags done' "the Info pane never suggested the tags of photos alike, or wrote one before a click, or a click, Undo, its chord in the Tags entry, a tag typed before it, the list of tags under it or the keyboard did not do what they say, or the details under them moved at a step, or a slow write never showed in the operation bar or held the main loop as the window closed over it" \
		env VIOLETEAR_BENCH_TAGS=1 sh -c 'exec timeout 120 "$0" "$HEADLESS_DIR/library"' "$violetear"
}

drill_hidden() {
	expect 'bench hidden add=true hid=2025/2025-08 Alps outside=refused' "Preferences offered no Add Folders… under Hidden Folders or hid a folder outside the library" \
		on_copy VIOLETEAR_BENCH_HIDDEN=1
}

drill_grid() {
	expect 'bench grid unselected kept=true' "the grid never painted its thumbnails or let the cells on screen wait after a jump or selected a photo again after Ctrl+Shift+A" \
		on_bulk VIOLETEAR_BENCH_GRID=1
}

drill_resize() {
	expect 'bench resize zoom slider=96,384' "the grid never took the columns that fit as the window grew, or Ctrl+plus, Ctrl+minus or the status bar's slider never sized its cells, or a zoom left a cell at another size or its thumbnail soft" \
		on_copy VIOLETEAR_BENCH_RESIZE=1
}

drill_search() {
	expect 'bench search backspace' "the grid's search bar never showed or hid or filtered as its keys and a smart album and a span of the timeline asked or a folder picked after them kept their search or a click on a year of the timeline did not open or close it or a BackSpace as it slid in was lost" \
		on_copy VIOLETEAR_BENCH_SEARCH=1
}

drill_cull() {
	expect 'bench cull .* rating=3 flag=pick' "the loupe's culling keys never reached the sidecar" \
		on_copy VIOLETEAR_BENCH_CULL=1
}

drill_import() {
	expect 'bench import copied=0 duplicates=[1-9]' "a second import of the same card copied something" \
		import_twice
}

drill_import_stop() {
	expect 'bench import-stop closed open=true temp=0' "closing the Import dialog during an import never asked Stop Import or never closed the dialog alone or left a temp file" \
		import_close VIOLETEAR_BENCH_IMPORT_STOP
}

drill_import_close() {
	expect 'bench import-close closed temp=0' "closing the window during an import never asked Stop and Close or never closed once the import stopped or left a temp file" \
		import_close VIOLETEAR_BENCH_IMPORT_CLOSE
}

drill_rename() {
	expect 'bench rename put-back photos=1 home=true freed=true' "the renamed photos never came back or the loupe, compare or survey never showed its renamed photo or a refused undo lost its step or a stopped rename was never put back or the Folders pane waited for the watcher's news of them or the library opened again kept its earlier grid" \
		on_copy VIOLETEAR_BENCH_RENAME=1
}

drill_compare() {
	expect 'bench compare rated .* rating=[1-5]' "compare's sides never followed each other or a landscape's pan put the portrait beside it back in the middle or its rating never reached the sidecar" \
		on_copy VIOLETEAR_BENCH_COMPARE=1
}

drill_survey() {
	expect 'bench survey dropped count=5' "survey never painted its photos or never dropped one" \
		on_copy VIOLETEAR_BENCH_SURVEY=1
}

drill_survey_follow() {
	expect 'bench survey-follow pair hugged=2' "survey did not follow the selection or outline the photo" \
		on_copy VIOLETEAR_BENCH_SURVEY_FOLLOW=1
}

drill_menu() {
	expect 'bench menu done' "the photo menu never opened by the keys in the grid or the loupe or survey or the duplicates or the quality view or on the map or by a right click on a grid card's padding, in compare or the loupe or offered what the view hides or its Open never reached the loupe or Shift+Left, Shift+Right or Tab failed in compare" \
		on_copy VIOLETEAR_BENCH_MENU=1
}

drill_zoom() {
	expect 'bench zoom pinch worst=' "Ctrl+scroll or a pinch moved the point under the pointer" \
		on_copy VIOLETEAR_BENCH_ZOOM=1
}

drill_loading() {
	expect 'bench loading survey spinner-at=' "a slow decode showed no spinner or a quick one showed it" \
		on_copy VIOLETEAR_BENCH_LOADING=1
}

drill_tree() {
	expect 'bench tree clicked root open=true' "the Folders pane never listed an empty folder or a folder's photos in their natural order, followed the loupe, opened a photo's menu, closed a stack a pick opened or picked and opened its rows by clicks or kept its root row open" \
		on_copy LIMIT=120 VIOLETEAR_BENCH_TREE=1
}

drill_edit() {
	expect 'bench edit crop turned=0.667 back=1.500' "the edit pane's slider moves never reached the loupe or a spot's placing and drag took two undos or a drag away and back left a step to undo or a held crop aspect did not turn with the crop" \
		on_copy LIMIT=120 VIOLETEAR_BENCH_EDIT=1
}

drill_export() {
	expect 'bench export .* ok' "the edited photo was never saved at its crop's size" \
		on_copy VIOLETEAR_BENCH_EXPORT=1
}

drill_stacks() {
	expect 'bench stacks stacked=[0-9]* opened=.* saved=true' "the grid's stacks never opened or folded their photos or the config never kept every photo on its own or a RAW+JPEG pair's partner lost its item as its stack closed" \
		on_copy VIOLETEAR_BENCH_STACKS=1
}

drill_speed() {
	expect 'bench speed run shown=' "the loupe never showed the 33 MP photos it stepped through" \
		env VIOLETEAR_BENCH_SPEED=1 sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && exec timeout 120 "$1" "$HEADLESS_DIR/copy"' \
		"$library" "$violetear"
}

drill_analysis() {
	expect 'bench analysis indexing [1-9]' "the status bar never counted the photos the analysis pass measured, or the operation bar came up for it" \
		on_bulk LIMIT=120 VIOLETEAR_BENCH_ANALYSIS=1
}

drill_similar() {
	expect 'bench similar duplicates=1' "the copies of a photo were never grouped with it or the grid made items of its own for the tab's photos or the tab never listed a copy added later or lost its active photo looking again or looked again behind the grid or held the operation bar for a cull or Enter never opened it in the loupe" \
		on_copy VIOLETEAR_BENCH_SIMILAR=1
}

drill_quality() {
	expect 'bench quality opened' "the blurred photo was never a suspect or never rejected or the scan after the rejection lost the selection or one after an unselect-all made one or Enter never opened it in the loupe" \
		on_copy VIOLETEAR_BENCH_QUALITY=1
}

drill_video() {
	expect 'bench video .* released=true\|bench video skipped' "the clip never waited muted on its first frame with Play Videos Automatically off, never played muted, its seek, volume and mute keys or its volume button did not do what they say, it did not go on from where it was left with its sound, or its file was never let go" \
		on_clip VIOLETEAR_BENCH_VIDEO=1
}

drill_slideshow() {
	expect 'bench slideshow done' "the slideshow never showed its five photos" \
		on_copy VIOLETEAR_BENCH_SLIDESHOW=1
}

drill_print() {
	expect 'bench print pages=3\|bench print skipped' "the print operation never wrote three pages turned to their photos" \
		on_copy VIOLETEAR_BENCH_PRINT=1
}

drill_preset_export() {
	expect 'bench preset-export remembered=Web 800 deleted=None' "the batch never saved its files at the export preset's size without their place, or the library opened again did not offer that preset" \
		env VIOLETEAR_BENCH_PRESET_EXPORT=1 sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && timeout 60 "$1" "$HEADLESS_DIR/copy" && \
			VIOLETEAR_BENCH_PRESET_EXPORT=again exec timeout 60 "$1" "$HEADLESS_DIR/copy"' "$library" "$violetear"
}

drill_busy() {
	expect 'bench busy quick=off before=off pulsing=pulse filled=0.50 after=off' "the operation bar flashed for a quick work or never pulsed once a work had run for 160 ms, filled or went as its work ended" \
		env VIOLETEAR_BENCH_BUSY=1 timeout 60 "$violetear"
}

drill_stop() {
	expect 'bench stop quick=empty pass=line before=line offered=stop stopped=true after=line ended=empty' "the analysis pass's line flashed for a quick pass, never came up, stayed beside Stop, never came back after it or outlived the pass, or the operation bar's Stop showed before the bar came up, never showed for a work that can be stopped, did not stop it or stayed once pressed, or either changed the status bar's height" \
		env VIOLETEAR_BENCH_STOP=1 timeout 60 "$violetear"
}

drill_batch_stop() {
	expect 'bench batch-stop palette offered=false listed=false stopped=true' "the batch dialog's Cancel or Stop in the palette never stopped the batch, Enter in the dialog did or Escape never closed it, or Stop was still offered after it" \
		on_bulk LIMIT=120 VIOLETEAR_BENCH_BATCH_STOP=1
}

drill_map() {
	expect 'bench map zoom=13 markers=' "the map never clustered the located photos" \
		on_copy VIOLETEAR_BENCH_MAP=1
}

drill_geotag() {
	expect 'bench geotag undone .* place=none' "the GPX's places never reached the sidecars or their undo never took them back" \
		on_copy VIOLETEAR_BENCH_GEOTAG=1
}

drill_shell() {
	expect 'bench shell ended held=0 recorded=0 tabs=0' "the held shell never came back with its screen and folder or after its holder ended or never ended" \
		on_shell
}

drill_shell_leave() {
	expect 'bench shell left held=0 asked=2' "a shell of no library ended without asking while a program ran in it or asked at its prompt" \
		off_shell
}

drill_shell_beside() {
	expect 'bench shell shows kept=true gone=true recorded=true' "a second window took the shell the first shows or listed the one it has yet to show, or a shell taken over was forgotten" \
		two_windows
}

drill_holds_apart() {
	expect 'bench holds-apart seen=0 own=1 kept=1' "a headless launch reached a holder outside its scratch directory or held no shell of its own" \
		holds_apart
}

drill_remote() {
	expect 'bench remote rated .* rating=3' "the library served over a pipe never showed its photos or its rating never reached the sidecar" \
		elsewhere VIOLETEAR_BENCH_REMOTE
}

drill_dav() {
	expect 'bench dav rated .* rating=3' "the library over WebDAV never showed its photos or its rating never reached the sidecar" \
		elsewhere VIOLETEAR_BENCH_DAV
}

drill_dav_again() {
	expect 'bench dav-again reopened sign-ins=1\|bench dav-again skipped' "a recent Nextcloud library whose app password is refused was never signed in again and opened, its new password was not kept, or it asked for a sign-in once more the next time" \
		elsewhere VIOLETEAR_BENCH_DAV_AGAIN
}

drill_palette() {
	expect 'bench palette opened .*DSCF0401' "the palette never ran its command or never opened the photo it found" \
		on_copy VIOLETEAR_BENCH_PALETTE=1
}

drill_palette_bulk() {
	expect 'bench palette opened .*DSCF0401' "the palette never found its photo among a few thousand" \
		on_bulk VIOLETEAR_BENCH_PALETTE=1
}

drill_undo() {
	expect 'bench undo tab focus=' "the window's history never undid or redid a rating or the Info pane never followed a culling key or the index's news or kept a text typed for one photo on the next or never showed a photo's own copyright again once the entry was emptied or Tab from its Tags stopped on a details value" \
		on_copy VIOLETEAR_BENCH_UNDO=1
}

drill_delete() {
	expect 'bench delete compare candidate=' "Delete never took a closed stack's photos and sidecars or the loupe's or compare's photo, or the grid, the loupe, compare or survey, in front or behind, did not step on from them" \
		on_copy VIOLETEAR_BENCH_DELETE=1
}

drill_sidebar() {
	expect 'bench sidebar width=280 narrowest=200 cut=none' "the sidebar never opened at 280 px or dragged down to 200 px or cut a label at 280 px" \
		on_copy VIOLETEAR_BENCH_SIDEBAR=1
}

drill_dav_loading() {
	expect 'bench dav-loading landed .* said-empty=false' "a library over WebDAV said it was empty while its photos were on their way, or held no places for them" \
		elsewhere VIOLETEAR_BENCH_DAV_LOADING
}

drill_remote_loading() {
	expect 'bench remote-loading landed .* said-empty=false' "a library over ssh said it was empty while its host walked it, or held no places for the photos the host had yet to read" \
		elsewhere VIOLETEAR_BENCH_REMOTE_LOADING
}

drill_recent() {
	expect 'bench recent clicked windows=2 here=third' "a library picked in Open Recent never opened in a window of its own, picking it again opened another window in place of raising its own, or one clicked with Shift held never took the place of the window's own" \
		on_copy VIOLETEAR_BENCH_RECENT=1
}

drill_windows() {
	expect 'bench windows launched raised=2 new=3' "New Window never showed one start screen, a folder opened from a window with a library never took the start screen's window or opened twice, Shift+Return in Open Recent never opened a library in the window it was picked in, or a second launch opened a library twice or not in a window of its own" \
		on_copy VIOLETEAR_BENCH_WINDOWS=1
}

drill_across() {
	expect 'bench across library here=DSCF0401.JPG there= ' "a loupe's tab dropped onto the start screen, an edge of another window's loupe or a library's bar never opened its photo there and closed, or one with an edit not saved, compare's or one of a photo the other library does not hold never went back" \
		on_copy VIOLETEAR_BENCH_ACROSS=1
}

drill_single() {
	expect 'bench single landed=IMG_0199.JPG reloaded=true' "a photo named on the command line never showed in the loupe of a window with no library, never stepped through its folder or took a rating, a second launch never handed its photo to its own window or the first one, photos of two folders named together never opened a window each, or a photo another tool added to the folder or wrote over the one shown never reached the window" \
		on_file "2025/2025-08 Alps/IMG_0105.JPG" VIOLETEAR_BENCH_SINGLE=1
}

drill_panes() {
	expect 'bench panes apart windows=2 loose=true' "the loupe never split into a second one by Ctrl+\\, the culling keys missed the pane in front, Shift+Alt+Right, Close Tabs in Pane or a tab's drag never moved the panes' tabs, or the loupe moved to a new window opened no window of its own" \
		on_copy VIOLETEAR_BENCH_PANES=1
}

drill_chrome() {
	expect 'bench chrome level layout=stacked ' "the sidebar's divider or one between two panes never followed a drag, showed it or went back to its default on a double-click, the sidebar never hid in a window below 760 sp or never came back at its width, or the tabs stood off the sidebar's first row" \
		on_copy VIOLETEAR_BENCH_CHROME=1
}

drill_split() {
	expect 'bench split header clicks=off,on grid=hidden' "Y never showed the original left of the divider and the edit right of it, the divider did not follow a drag, \\ did not toggle on a tap and show the original only while held, or the header's Before and After did not turn the split view off and on or stayed with the grid in front" \
		on_copy VIOLETEAR_BENCH_SPLIT=1
}

drill_reload() {
	expect 'bench reload unedited reloaded=true banner=false' "a file changed on disk under an unsaved edit never asked in a banner, Reload or Keep Editing did not do what they say, or an unedited photo did not reload without asking" \
		on_copy VIOLETEAR_BENCH_RELOAD=1
}

drill_loupes() {
	expect 'bench loupes lone front=grid' "an edit reached one of two loupes on its photo alone, the Edit pane drew the histogram of a loupe it does not edit, or a loupe behind another tab or beside the one in front kept the old name of a photo renamed, never reloaded one saved over, left one saved over or with edits not saved, or kept one that another tool removed" \
		on_copy VIOLETEAR_BENCH_LOUPES=1
}

drill_gone() {
	expect 'bench gone closed front=Loupe' "compare or survey behind another tab never reloaded a photo saved over or showed its new stars, compare stepped to one with its old stars, either kept the old name of a photo renamed or a photo another tool removed, left one that was gone for a moment, holds edits not saved or was renamed and put back, or took the front as it closed" \
		on_copy VIOLETEAR_BENCH_GONE=1
}

drill_start() {
	expect 'bench start width=.* elsewhere=beside' "the start page never fit a window of 360 px, at Large Text too, or wrapped its buttons in a wide one" \
		env VIOLETEAR_BENCH_START=1 timeout 60 "$violetear"
}

# The ssh ahead in PATH answers nothing, so the connection stays on its way and reaches no host.
drill_connecting() {
	expect 'bench connecting again=1' "GTK warned of something as an address typed connected, Escape never closed that, a second pick of a library on a host while it connects started a second connection, or one cancelled could not be asked for again" \
		env VIOLETEAR_BENCH_CONNECTING=1 G_DEBUG=fatal-warnings sh -c 'mkdir "$HEADLESS_DIR/bin" && printf "#!/bin/sh\nexec sleep 8\n" >"$HEADLESS_DIR/bin/ssh" && \
			chmod +x "$HEADLESS_DIR/bin/ssh" && PATH="$HEADLESS_DIR/bin:$PATH" exec timeout 60 "$0" "$HEADLESS_DIR/library"' "$violetear"
}

drill_camera() {
	expect 'bench camera closed session=closed' "the fake camera's live view or settings never reached the Camera tab, a click on the live view never focused there with its AF frame drawn in green, its button never cancelled that, one beside the image or one too many reached the camera, its shots never landed under the template's next free numbers, a pair split, or closing the tab never ended the session" \
		on_copy VIOLETEAR_BENCH_CAMERA=1
}

drill_camera_wifi() {
	expect 'bench camera-wifi forgot cameras=0 key=false listed=false' "Connect over Wi-Fi… never stopped at a changed key, showed the fingerprint to compare, connected the fake camera over PTP/IP with Remember off and shot once, did not keep the camera and its key, closing the tab never ended the session, what the dialog said was out of view with a camera listed, or the button on the camera's row never forgot it and its changed key" \
		on_copy VIOLETEAR_BENCH_CAMERA_WIFI=1
}

drill_camera_waiting() {
	expect 'bench camera-waiting discarded .* landed=2 closed=true' "shots that could not be saved were lost, landed out of order or changed, the Camera tab's banner never said that they wait or its Try Again never landed them, or closing the tab or the window never asked first" \
		env VIOLETEAR_BENCH_CAMERA_WAITING="${WAITING_SHOTS:-1}" sh -c 'cp -r "$0" "$HEADLESS_DIR/copy" && exec timeout 90 "$1" "$HEADLESS_DIR/copy"' \
		"$library" "$violetear"
}

drill_raw() {
	expect 'bench raw paste .* ok' "a RAW's cell never showed its embedded preview beside a placeholder's broken-image sign, the loupe never showed its development, its edits did not start at its baseline, render its part at 100 % or save it whole with its camera, or a paste or Reset All mistook its baseline for an edit" \
		on_copy VIOLETEAR_BENCH_RAW=1
}

drill_frame() {
	expect 'bench frame clip=.* cached=true\|bench video skipped' "a video's cell never showed a frame of it from the shared cache or showed the black one it starts with, the empty placeholder showed one, or survey never had one made" \
		on_clip VIOLETEAR_BENCH_FRAME=1
}

drill_remote_delete() {
	expect 'bench remote-delete removed loupe=' "Move to Trash… on a library over ssh never asked Delete Permanently? once, or never deleted the closed stack's photos and sidecars on the host, or the grid did not step on to the photo after it, or the loupe from one another tool removed there" \
		elsewhere VIOLETEAR_BENCH_REMOTE_DELETE
}

drill_dav_delete() {
	expect 'bench dav-delete deleted photos=2' "Move to Trash… on a library on Nextcloud never asked to move the photos to its trash, or never deleted the closed stack's photos and sidecars on the server, or the grid did not step on to the photo after it" \
		elsewhere VIOLETEAR_BENCH_DAV_DELETE
}

drill_remote_rename() {
	expect 'bench remote-rename undone ' "a rename on a library over ssh was never planned or run on the host, or the grid's item never took the new name, or the window's Undo never gave the photo its name back" \
		elsewhere VIOLETEAR_BENCH_REMOTE_RENAME
}

drill_dav_rename() {
	expect 'bench dav-rename undone ' "a rename on a library over WebDAV was never planned or run on the server, or the grid's item never took the new name, or the window's Undo never gave the photo its name back" \
		elsewhere VIOLETEAR_BENCH_DAV_RENAME
}

drill_remote_geotag() {
	expect 'bench remote-geotag undone .* place=none' "Geotag from GPX on a library over ssh never wrote the places into the host's sidecars, or its Undo never took them back" \
		elsewhere VIOLETEAR_BENCH_REMOTE_GEOTAG
}

drill_dav_geotag() {
	expect 'bench dav-geotag undone .* place=none' "Geotag from GPX on a library over WebDAV never wrote the places into the server's sidecars, or its Undo never took them back" \
		elsewhere VIOLETEAR_BENCH_DAV_GEOTAG
}

drill_remote_duplicates() {
	expect 'bench remote-duplicates groups=' "Find Duplicates on a library over ssh never listed a copy made on the host with its photo" \
		elsewhere VIOLETEAR_BENCH_REMOTE_DUPLICATES
}

drill_remote_batch() {
	expect 'bench remote-batch saved=2 failed=1' "Apply a Preset to the Selection on a library over ssh never saved its photos here with their ratings, or a photo gone from the host failed more than itself" \
		elsewhere VIOLETEAR_BENCH_REMOTE_BATCH
}

drill_dav_batch() {
	expect 'bench dav-batch saved=2 failed=1' "Apply a Preset to the Selection on a library over WebDAV never saved its photos here with their ratings, or a photo gone from the server failed more than itself" \
		elsewhere VIOLETEAR_BENCH_DAV_BATCH
}

drill_remote_import() {
	expect 'bench remote-import copied=[1-9][0-9]* again=0' "an import into a library over ssh never landed its photos whole on the host with their sidecars, or copied them again, or changed the card" \
		elsewhere VIOLETEAR_BENCH_REMOTE_IMPORT
}

drill_dav_import() {
	expect 'bench dav-import cut arrived=[1-9]' "an import into a library over WebDAV never landed its photos whole on the server with their sidecars, or one whose link broke off left half a photo or was never finished by the next" \
		elsewhere VIOLETEAR_BENCH_DAV_IMPORT
}

if [ -n "${HEADLESS_DIR-}" ]; then
	# Inside the launch headless.sh set up for the one drill named.
	"drill_$1"
else
	# shellcheck disable=SC2046 # one word per drill name
	[ $# -gt 0 ] || set -- $(sed -n 's/^drill_\([a-z_]*\)() {$/\1/p' "$0")
	# What a drill ended midway held down stays down on an X server that never resets.
	python3 "$repo/build-aux/xtest.py" ":${DISPLAY_NUM:-99}" release
	for drill; do
		echo "drill $drill"
		"$repo/build-aux/headless.sh" "$0" "$violetear" "$library" "$drill" || {
			status=$?
			echo "drills: $drill failed, its launch's exit status $status"
			exit $status
		}
	done
fi
