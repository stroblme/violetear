//! What a session does for the card in the camera's slot 1 beside shooting, listing its photos,
//! handing out previews and fetching files, a step at a time.
//!
//! A step is a request or a few that belong together, and the loop takes one between two polls and
//! only where nothing else was asked of it, so all else on the session waits for one at most.
//! Nothing is asked of the card before the app asks for it or an earlier session left photos to fetch.

use crate::{Landing, News, POLL, STALLED, Slot, lock};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use violetear_camera::card::{self, ARW, File, HEIF, JPEG, Preview, Shot, Size};
use violetear_camera::{Camera, Error, Result};
use violetear_core::import::Held;

/// The most bytes of a file asked for at once, which a press of Shoot waits behind.
///
/// At the 0.7 MB/s the a7C II was measured at over Wi-Fi (2026-12-24) it takes 0.37 s, which with the
/// settings read before the press is seen stays within half a second.
const PIECE: u32 = 256 << 10;
/// How long the card is given to become readable as it is opened.
const MOUNT: Duration = if cfg!(test) {
    Duration::from_millis(150)
} else {
    card::MOUNT
};

/// The formats of a photo's files, which tell it from a movie.
const PHOTOS: [u32; 3] = [JPEG, ARW, HEIF];

/// What the app asks of the card, beside the previews it wants ([`Slot::previews`]).
pub enum CardCommand {
    /// Open the card and list its photos anew.
    Open,
    /// List on from where the listing stands, or anew where it stands nowhere.
    More,
    /// Fetch the files of these shots, which the session listed, after those asked for before.
    Fetch(Vec<Shot>),
    /// Let go of the file under way and of those not begun.
    Stop,
}

/// What the session tells of the card.
pub enum CardNews {
    /// The card was opened, so its photos are listed anew.
    Opened,
    /// More photos of the card, the newest day first, or none after the last.
    Listed(Vec<Shot>),
    /// The card could not be opened or listed on, with why.
    Failed(String),
    /// The small preview of the shot of this number, a JPEG or a HEIF as the camera made it.
    Preview(u32, Vec<u8>),
    /// The large one, empty where the camera can make none, so nobody waits for it.
    Large(u32, Vec<u8>),
    /// How the fetch stands, after each piece.
    Fetching(Fetching),
}

/// How a fetch stands, which is over once all its files are done and 0 of 0 once stopped. One the
/// camera broke off goes on with these numbers in the next session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fetching {
    /// How many files landed, wait to land or were given up, of how many asked for.
    pub done: usize,
    pub of: usize,
    /// How much of all their bytes is done, with what came of the file under way, and how many
    /// they are.
    pub bytes: u64,
    pub size: u64,
    /// Whether nothing can be fetched before a photo the last session left is found again.
    pub seeking: bool,
}

/// The files to fetch from the card. The landing holds them, as those left when the camera goes away
/// are fetched in the next session.
// ponytail: in memory alone, so they go with the process, which Android ends at will while no
// camera is connected. Write down the names, sizes and times of those lost if that is missed, and
// connect again without a tap on Reconnect.
#[derive(Default)]
pub(crate) struct Fetch {
    /// The files with their shots by the numbers this session knows them by, the first under way.
    files: VecDeque<(Shot, File)>,
    /// Those the last session left, whose numbers may name other shots now, so each waits until a
    /// listing brings it again.
    lost: Vec<(Shot, File)>,
    /// How the whole fetch stood before the file under way.
    stands: Fetching,
    /// What came of that file, and the files of its shot that came whole, which all land together.
    bytes: Vec<u8>,
    came: Vec<(String, Held)>,
}

impl Fetch {
    /// Whether a piece can be read, which a full memory holds back unless its shot was begun.
    fn reads(&self, full: bool) -> bool {
        let begun = !self.bytes.is_empty() || !self.came.is_empty();
        !self.files.is_empty() && (!full || begun)
    }

    /// Forget the numbers with the session they came from, and answer the files of a shot begun.
    pub fn lose(&mut self) -> Vec<(String, Held)> {
        self.lost.extend(self.files.drain(..));
        self.bytes = Vec::new();
        std::mem::take(&mut self.came)
    }

    /// Take up what was lost and is among `shots`, just listed, known by a file's name and size and
    /// by when it was taken, which no two photos share. After the `last` of them the others are
    /// given up.
    fn find(&mut self, shots: &[Shot], last: bool, say: &dyn Fn(News)) {
        let before = self.lost.len();
        for shot in shots {
            self.lost.retain(|(was, file)| {
                let same = |now: &&File| (&now.name, now.size) == (&file.name, file.size);
                let now = shot.files.iter().find(same);
                let now = now.filter(|_| shot.taken == was.taken);
                (self.files).extend(now.map(|now| (shot.clone(), now.clone())));
                now.is_none()
            });
        }
        if last && !self.lost.is_empty() {
            let gone = match self.lost.len() {
                1 => "1 photo left to fetch was".to_string(),
                n => format!("{n} photos left to fetch were"),
            };
            say(News::Note(format!("{gone} not found on the card")));
            for (_, file) in self.lost.drain(..) {
                self.stands.done += 1;
                self.stands.bytes += file.size;
            }
        }
        if self.lost.len() < before {
            self.tell(say);
        }
    }

    /// Tell how the fetch stands.
    pub fn tell(&self, say: &dyn Fn(News)) {
        say(News::Card(CardNews::Fetching(Fetching {
            bytes: self.stands.bytes + self.bytes.len() as u64,
            seeking: self.files.is_empty() && !self.lost.is_empty(),
            ..self.stands
        })));
    }
}

/// The file that stands for `shot`, its JPEG where it has one.
pub fn shown(shot: &Shot) -> Option<&File> {
    let jpeg = shot.files.iter().find(|file| file.format == JPEG);
    jpeg.or(shot.files.first())
}

/// What is still to do for the card.
#[derive(Default)]
pub(crate) struct Card {
    /// Since when the card is to be opened.
    opening: Option<Instant>,
    /// Whether it was opened and can be listed on, and whether that was asked for.
    open: bool,
    listing: bool,
    /// Whether the last step made a preview, since previews take turns with the fetch.
    previewed: bool,
    /// When to try again after the camera did not get at its card, and whether that was told.
    resume: Option<Instant>,
    told: bool,
}

impl Card {
    /// What a new session has to do, which is to look for the photos the last one left.
    pub fn begin(landing: &Mutex<Landing>, model: &str, say: &dyn Fn(News)) -> Card {
        let mut landing = lock(landing);
        // One that panicked left its numbers behind.
        landing.leave_fetch(model, say);
        let seeks = !landing.fetch.lost.is_empty();
        if seeks {
            landing.fetch.tell(say);
        }
        Card {
            opening: seeks.then(Instant::now),
            ..Card::default()
        }
    }

    pub fn ask(&mut self, asked: CardCommand, landing: &Mutex<Landing>, say: &dyn Fn(News)) {
        match asked {
            CardCommand::More if self.open => self.listing = true,
            CardCommand::Open | CardCommand::More => {
                (self.opening, self.open, self.listing) = (Some(Instant::now()), false, false);
            }
            CardCommand::Fetch(shots) => {
                let mut landing = lock(landing);
                if landing.fetch.files.is_empty() && landing.fetch.lost.is_empty() {
                    landing.fetch.stands = Fetching::default();
                }
                for shot in shots {
                    let queued = |(queued, _): &(Shot, File)| queued.id == shot.id;
                    if landing.fetch.files.iter().any(queued) {
                        continue;
                    }
                    let wanted = landing.wanted(&shot);
                    let fetch = &mut landing.fetch;
                    match wanted {
                        Ok(files) => {
                            fetch.stands.of += files.len();
                            fetch.stands.size += files.iter().map(|file| file.size).sum::<u64>();
                            let files = files.into_iter().map(|file| (shot.clone(), file));
                            fetch.files.extend(files);
                        }
                        Err(why) => say(News::Note(why)),
                    }
                }
                landing.fetch.tell(say);
            }
            CardCommand::Stop => lock(landing).stop_fetch(say),
        }
    }

    /// Whether a step can be taken now. A file the camera holds in its memory comes first, as before
    /// the live view.
    pub fn ready(&self, camera: &Camera, slot: &Slot, landing: &Mutex<Landing>) -> bool {
        !camera.holds_files()
            && self.resume.is_none_or(|at| Instant::now() >= at)
            && (self.opening.is_some()
                || self.listing
                || slot.wants_preview()
                || to_fetch(landing) != (false, false))
    }

    /// Take the next step, which fails only where the session is lost. `model` names the camera
    /// where a photo's EXIF names none.
    pub fn step(
        &mut self,
        camera: &mut Camera,
        slot: &Slot,
        landing: &Mutex<Landing>,
        model: &str,
        say: &dyn Fn(News),
    ) -> Result<()> {
        let readable = camera.card_readable(card::Slot::One);
        if !readable && self.opening.is_some_and(|since| since.elapsed() < MOUNT) {
            // Looked at again after the next poll, which reads what the camera says of it.
            self.resume = Some(Instant::now() + POLL);
            return Ok(());
        }
        let asked = self.opening.is_some() || self.listing;
        let previews = slot.wants_preview();
        let (seeks, reads) = to_fetch(landing);
        self.previewed = !asked && previews && !(self.previewed && (seeks || reads));
        // Those found are fetched before the others are looked for, which may take the whole card.
        let listing = asked || seeks && !reads && !self.previewed;
        let stepped = match readable {
            false => Err(Error::Locked),
            true if listing => self.list(camera, landing, say),
            true if self.previewed => preview(camera, slot, say),
            true if reads => piece(camera, landing, model, say),
            true => Ok(()),
        };
        let e = match stepped {
            Ok(()) => {
                self.resume = None;
                // While photos are looked for each try opens the card again, which is told once.
                self.told &= seeks;
                return Ok(());
            }
            Err(e @ Error::Link(_)) => return Err(e),
            Err(e) => e,
        };
        if listing {
            // A card that cannot be read now is listed on later from where that stood.
            self.open &= matches!(e, Error::NotNow(_) | Error::Locked);
            (self.opening, self.listing) = (None, false);
        }
        if asked {
            let why = format!("Cannot list the card: {e}");
            say(News::Card(CardNews::Failed(why)));
        }
        if seeks && self.told && matches!(e, Error::Garbled(_) | Error::OutOfStep) {
            // It breaks off each time, so this is as far as the card can be listed.
            lock(landing).fetch.find(&[], true, say);
        } else if seeks || !asked {
            // It is the card that cannot be read now and no single file, so all of it stays wanted.
            self.resume = Some(Instant::now() + STALLED);
            if !std::mem::replace(&mut self.told, true) {
                say(News::Note(format!("Cannot read the card: {e}")));
            }
        }
        Ok(())
    }

    /// Open the card, or read its next page, which may bring no photo whose turn it is.
    fn list(
        &mut self,
        camera: &mut Camera,
        landing: &Mutex<Landing>,
        say: &dyn Fn(News),
    ) -> Result<()> {
        if self.opening.is_some() || !self.open {
            self.open = !camera.open_card(card::Slot::One)?.is_empty();
            (self.opening, self.listing) = (None, self.open);
            say(News::Card(CardNews::Opened));
            if self.open {
                return Ok(());
            }
        }
        // An empty card is never asked for its shots.
        let page = match self.open {
            true => camera.next_shots()?,
            false => None,
        };
        let last = page.is_none();
        let mut shots = page.unwrap_or_default();
        shots.retain(|shot| shot.files.iter().any(|f| PHOTOS.contains(&f.format)));
        lock(landing).fetch.find(&shots, last, say);
        if last || !shots.is_empty() {
            self.listing = false;
            say(News::Card(CardNews::Listed(shots)));
        }
        Ok(())
    }
}

/// Whether photos the last session left are still to be found, and whether a piece of a file can be
/// read. Neither is while the shots that wait are tried again, for which the camera need not wait.
fn to_fetch(landing: &Mutex<Landing>) -> (bool, bool) {
    landing.try_lock().map_or((false, false), |landing| {
        let fetch = &landing.fetch;
        (!fetch.lost.is_empty(), fetch.reads(landing.full()))
    })
}

/// Read a piece of the file under way, and land its shot once every file of it came.
fn piece(
    camera: &mut Camera,
    landing: &Mutex<Landing>,
    model: &str,
    say: &dyn Fn(News),
) -> Result<()> {
    let under_way = |fetch: &Fetch| Some((fetch.files.front()?.clone(), fetch.bytes.len()));
    let Some(((shot, file), at)) = under_way(&lock(landing).fetch) else {
        return Ok(());
    };
    let read = match camera.read(&shot, &file, at as u64, PIECE) {
        Err(e @ (Error::Link(_) | Error::NotNow(_))) => return Err(e),
        read => read,
    };
    let mut landing = lock(landing);
    let fetch = &mut landing.fetch;
    if fetch.files.is_empty() {
        // It was stopped meanwhile.
        return Ok(());
    }
    match read {
        Ok((bytes, _)) => {
            fetch.bytes.extend(bytes);
            if (fetch.bytes.len() as u64) < file.size {
                fetch.tell(say);
                return Ok(());
            }
            let bytes = std::mem::take(&mut fetch.bytes);
            fetch.came.push((file.name, Held::Fetched(bytes)));
        }
        Err(e) => {
            say(News::Note(format!("Cannot fetch {}: {e}", file.name)));
            fetch.bytes.clear();
        }
    }
    fetch.stands.done += 1;
    fetch.stands.bytes += file.size;
    fetch.files.pop_front();
    let more = (fetch.files.front()).is_some_and(|(next, _)| next.id == shot.id);
    if !more && !fetch.came.is_empty() {
        let came = std::mem::take(&mut fetch.came);
        landing.land(came, model, say);
    }
    landing.fetch.tell(say);
    Ok(())
}

/// Make the large preview wanted, or else the first of the small ones. One the camera cannot make is
/// wanted no more.
///
/// It is asked of the shot's RAW where there is one, which took the a7C II 0.2 s for a small one
/// where a JPEG took half a second.
fn preview(camera: &mut Camera, slot: &Slot, say: &dyn Fn(News)) -> Result<()> {
    let large = lock(&slot.large).clone();
    let size = if large.is_some() {
        Size::Large
    } else {
        Size::Small
    };
    let Some(shot) = large.or_else(|| lock(&slot.previews).front().cloned()) else {
        return Ok(());
    };
    let raw = shot.files.iter().find(|file| file.format == ARW);
    let made = raw
        .or(shot.files.first())
        .map(|file| camera.preview(&shot, file, size));
    if let Some(Err(e @ (Error::Link(_) | Error::NotNow(_)))) = made {
        return Err(e);
    }
    let picture = match made {
        Some(Ok(Preview::Jpeg(picture) | Preview::Heif(picture))) => picture,
        Some(Err(e)) => {
            tracing::debug!("no preview of shot {}: {e}", shot.id);
            Vec::new()
        }
        None => Vec::new(),
    };
    // The app may want others by now.
    match size {
        Size::Large => {
            lock(&slot.large).take_if(|wanted| wanted.id == shot.id);
            say(News::Card(CardNews::Large(shot.id, picture)));
        }
        Size::Small => {
            lock(&slot.previews).retain(|wanted| wanted.id != shot.id);
            if !picture.is_empty() {
                say(News::Card(CardNews::Preview(shot.id, picture)));
            }
        }
    }
    Ok(())
}
