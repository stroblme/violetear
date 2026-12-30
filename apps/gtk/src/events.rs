//! What the library's worker reports, and what the window does about it.

use crate::toasts::Toast;
use crate::window::Window;
use gtk::glib;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use violetear_core::Event;

/// Bring the events of the window's `nth` library into the main loop, through a channel it
/// awaits, as accent's `start_events` does. A thread waits on the worker's receiver and passes
/// each event on, and the loop ends with the window, or once the library is dropped and a newer
/// one is open, so a dropped library's events still on their way never reach the newer one.
pub fn start(window: &Rc<Window>, events: Receiver<Event>, nth: u64) {
    let window = Rc::downgrade(window);
    let (tx, mut rx) = futures_channel::mpsc::unbounded();
    let spawned = std::thread::Builder::new()
        .name("violetear-events".to_string())
        .spawn(move || {
            for event in events {
                if tx.unbounded_send(event).is_err() {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("Cannot hear the library: {e}");
    }
    glib::spawn_future_local(async move {
        while let Ok(event) = rx.recv().await {
            let Some(window) = window.upgrade().filter(|w| w.opened.get() == nth) else {
                return;
            };
            #[cfg(feature = "bench")]
            crate::bench::heard(&window, &event);
            window.on_event(event);
        }
    });
}

impl Window {
    /// The panes and tabs that show the library hear of its changes here.
    fn on_event(self: &Rc<Self>, event: Event) {
        // The first walk landed, or no walk ever will, either of which ends an opening's wait.
        if matches!(event, Event::Walked | Event::WorkerGone(_))
            && self.loading.take().is_some()
            && event == Event::Walked
        {
            crate::camera::land_left(self);
        }
        // Nor does the analysis pass or a walk go on after their worker.
        if matches!(event, Event::WorkerGone(_)) {
            self.count_batch(0, 0);
            self.walking.take();
        }
        self.palette.heard(&event);
        if let Event::Changed(rel) | Event::Removed(rel) = &event {
            self.folders.heard(rel);
        }
        if let Event::Removed(rel) = &event {
            // A photo renamed and then removed before the index heard of either goes by its old
            // name alone.
            let renamed = self.grid().and_then(|g| g.renamed_from(rel));
            for rel in renamed.into_iter().chain([rel.clone()]) {
                self.photo_removed(rel);
            }
        }
        match event {
            Event::Walked
            | Event::Changed(_)
            | Event::Removed(_)
            | Event::Folders
            | Event::Coming(_) => self.refresh_soon(),
            Event::Walking(on) => drop(self.walking.replace(on.then(|| self.busy.start()))),
            // Hashes and quality scores, which the similar photos and quality views wait for.
            Event::Analysed {
                measured,
                left,
                vectors_only,
            } => self.analysed(measured, left, vectors_only),
            // A photo shown meanwhile may have only some of its tags.
            Event::AllVectors => {
                self.info.suggested.ask();
                #[cfg(feature = "bench")]
                self.info.suggested.complete.set(true);
            }
            Event::PutBack(n) => {
                let photos = crate::window::photos(n);
                self.toast(&format!("Undid a stopped rename of {photos}"))
            }
            Event::Unnamed(n) => {
                let photos = crate::window::photos(n);
                self.toast(&format!("Left out {photos} without a UTF-8 name"))
            }
            Event::Unwatched => self.toast(
                "Some folders are not watched for changes. Raise fs.inotify.max_user_watches and reopen the library",
            ),
            // A host's link lost unasked, which the window connects again by itself.
            Event::WorkerGone(why)
                if matches!(
                    self.library().as_deref(),
                    Some(crate::source::Source::Ssh { .. })
                ) =>
            {
                tracing::warn!("{why}");
                self.connection_down(&why);
            }
            // Said once, since nothing indexes or watches the library after it.
            Event::WorkerGone(why) => {
                tracing::warn!("{why}");
                // The places held for photos still coming, which none are now, go.
                self.refresh_soon();
                let address = self.library().map(|l| l.address());
                let weak = Rc::downgrade(self);
                let reopen = move || {
                    if let (Some(window), Some(address)) = (weak.upgrade(), &address) {
                        window.open_address(address);
                    }
                };
                self.toasts.add(
                    Toast::new("This library is no longer watched or indexed")
                        .button("_Reopen", reopen),
                );
            }
        }
    }
}
