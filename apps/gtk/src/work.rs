//! Work kept off the main loop: reads, decodes and thumbnails on GLib's pool, and the sidecar
//! writes on one thread of their own, in order. Work on the main loop that waits for a run of
//! calls to pause is put off through [`Later`].

use gtk::{gio, glib};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Run `work` on GLib's pool and hand its result back on the main loop, `None` if it panicked.
pub async fn off_thread<T: Send + 'static>(
    what: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    match gio::spawn_blocking(work).await {
        Ok(done) => Some(done),
        Err(_) => {
            tracing::warn!("the {what} worker panicked");
            None
        }
    }
}

/// What runs once a run of calls pauses: [`Later::after`] puts its work in place of what waited.
/// The source clears its own slot before the work runs, since removing a source that already
/// fired is a GLib critical.
#[derive(Default)]
pub struct Later(Rc<RefCell<Option<glib::SourceId>>>);

impl Later {
    /// Run `work` after `delay`, in place of what was waiting.
    pub fn after(&self, delay: Duration, work: impl FnOnce() + 'static) {
        self.cancel();
        let slot = self.0.clone();
        let id = glib::timeout_add_local_once(delay, move || {
            slot.take();
            work();
        });
        self.0.replace(Some(id));
    }

    /// Drop what was waiting, and answer whether anything was.
    pub fn cancel(&self) -> bool {
        self.0.take().map(glib::SourceId::remove).is_some()
    }

    /// Whether anything is waiting.
    #[cfg(feature = "bench")]
    pub fn waiting(&self) -> bool {
        self.0.borrow().is_some()
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// One thread that runs its jobs in the order they were given, so two edits of one photo reach
/// its sidecar in the order they were made. It ends once the last handle to it is dropped and its
/// queue is done.
#[derive(Clone)]
pub struct Serial {
    jobs: mpsc::Sender<Job>,
    /// How many jobs are given and not done.
    left: Arc<AtomicUsize>,
}

impl Serial {
    pub fn new(name: &str) -> Serial {
        let (jobs, rx) = mpsc::channel::<Job>();
        let left = Arc::new(AtomicUsize::new(0));
        let done = left.clone();
        let spawned = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                for job in rx {
                    // A job that panics loses its own answer and nothing else.
                    let _ = catch_unwind(AssertUnwindSafe(job));
                    done.fetch_sub(1, Ordering::Relaxed);
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("Cannot start the {name} thread: {e}");
        }
        Serial { jobs, left }
    }

    /// Whether every job given is done.
    pub fn is_idle(&self) -> bool {
        self.left.load(Ordering::Relaxed) == 0
    }

    /// Queue `job`, which is dropped where there is no thread to do it.
    fn give(&self, job: Job) {
        self.left.fetch_add(1, Ordering::Relaxed);
        if self.jobs.send(job).is_err() {
            self.left.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Queue `work` at once after every job given before it, and hand its result back on the main
    /// loop, `None` if it panicked.
    pub fn run<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(
        &self,
        work: F,
    ) -> impl Future<Output = Option<T>> + use<T, F> {
        let (tx, rx) = futures_channel::oneshot::channel();
        self.give(Box::new(move || {
            let _ = tx.send(work());
        }));
        async move { rx.await.ok() }
    }

    /// Wait on the calling thread until every job given so far is done.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        self.give(Box::new(move || {
            let _ = tx.send(());
        }));
        let _ = rx.recv();
    }
}
