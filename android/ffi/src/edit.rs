//! A photo edited on the phone, its adjustments with their undo and redo, the pictures its
//! preview renders to and its saves, all of them the desktop's own.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use colibri_core::develop::crop::{self, Edges};
use colibri_core::develop::geometry::Crop;
use colibri_core::develop::{self, Geometry, History, Params, Pipeline, Rgba32F};
use colibri_core::export::{self, ExportOptions, Format};
use colibri_core::fs::{self, Etag};
use colibri_core::{Error, Kind, color, decode};

use crate::Answer;

/// The long edge of a look's preview, about what a tile of 72 dp shows on a sharp screen.
const LOOK_EDGE: u32 = 384;

/// The folder beside a photo its copies go into, as the desktop's Save As proposes.
const EDITED: &str = "edited";

/// The names of the built-in looks, in the order [`PhotoEditor::look`] counts them.
#[uniffi::export]
pub fn looks() -> Vec<String> {
    develop::looks().iter().map(|l| l.name.into()).collect()
}

/// The names of the aspects a crop can hold, in the order [`PhotoEditor::aspect`] counts them.
#[uniffi::export]
pub fn aspects() -> Vec<String> {
    crop::ASPECTS
        .iter()
        .map(|(name, _)| (*name).into())
        .collect()
}

/// Pixels as Android's `Bitmap` takes them, sRGB in RGBA8 with the colours multiplied by their
/// alpha.
#[derive(uniffi::Record)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    fn of(pixels: &Rgba32F) -> Picture {
        let mut rgba = color::to_srgb8(pixels);
        for p in rgba.as_chunks_mut::<4>().0 {
            if p[3] < 255 {
                let a = u16::from(p[3]);
                for c in &mut p[..3] {
                    *c = (u16::from(*c) * a / 255) as u8;
                }
            }
        }
        Picture {
            width: pixels.width,
            height: pixels.height,
            rgba,
        }
    }
}

/// How large a render is that lies in the caller's own buffer.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct Rendered {
    pub width: u32,
    pub height: u32,
}

/// What the screen shows of an edit beside its picture.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EditState {
    pub can_undo: bool,
    pub can_redo: bool,
    /// Whether the photo is edited and not saved as it now stands.
    pub unsaved: bool,
    pub auto_exposure: bool,
    pub auto_white_balance: bool,
    /// Which of [`looks`] the photo holds.
    pub looks: Vec<bool>,
    /// The place in [`aspects`] of the one the crop is held to.
    pub aspect: u32,
    /// Degrees clockwise, from -45 to 45.
    pub straighten: f32,
    pub crop: CropBox,
}

/// The crop's edges as shares of the uncropped photo's width and height, as the crop tool shows it.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CropBox {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// The adjustments and what the tools hold while a finger is down.
struct Edit {
    history: History,
    /// The place in [`aspects`] of the one last chosen and the ratio it gave the crop, which the
    /// crop may have left since.
    aspect: Option<(u32, f32)>,
    /// The adjustments before Auto Exposure and Auto White Balance were last switched on, which
    /// switching one off puts its values back from.
    before_auto: [Params; 2],
    grab: Option<Grab>,
    /// The crop as the straighten under way found it, `None` between two of them.
    straightened: Option<Option<Crop>>,
}

/// The crop's edges a finger holds, on the uncropped photo drawn `size` large.
struct Grab {
    edges: Edges,
    from: Crop,
    size: [f64; 2],
    /// How small the crop gets.
    least: f64,
    /// The steps as the finger found them.
    before: History,
}

/// A photo open in the editor. Every change answers the state after it at once, since none waits
/// for a render, and [`render`](Self::render) makes the picture of whatever stands by then.
#[derive(uniffi::Object)]
pub struct PhotoEditor {
    path: PathBuf,
    /// The file as it was decoded, which an overwrite has to find there still.
    etag: Etag,
    /// The preview's size, upright.
    size: (u32, u32),
    /// What both automatic fixes make of the photo.
    auto: Params,
    /// The preview small, for the looks, and what they were last rendered with.
    small: Mutex<(Rgba32F, Vec<Params>)>,
    edit: Mutex<Edit>,
    /// The preview's pipeline and what it rendered last. Whoever takes both locks takes this first.
    preview: Mutex<(Pipeline, Option<Params>)>,
}

#[uniffi::export]
impl PhotoEditor {
    /// Open the photo at `path`, its preview `edge` pixels long at most. The core develops a RAW,
    /// which the phone leaves to the desktop, so one is refused as a format no decoder reads is.
    #[uniffi::constructor]
    pub fn open(path: String, edge: u32) -> Answer<Self> {
        let path = PathBuf::from(path);
        if Kind::of(&path) != Some(Kind::Image) {
            return Err(decode::unsupported(&path).into());
        }
        // Before it is read, so a change from here on is one an overwrite refuses.
        let etag = Etag::of(&path)?;
        let input = decode::decode_scaled(&path, edge)?.pixels;
        let auto = develop::auto_exposure(&input, &Params::default());
        let auto = develop::auto_white_balance(&input, &auto);
        let (width, height) = decode::fit(input.width, input.height, LOOK_EDGE);
        Ok(PhotoEditor {
            path,
            etag,
            size: (input.width, input.height),
            auto,
            small: Mutex::new((
                decode::resized(input.clone(), width, height, true)?,
                Vec::new(),
            )),
            edit: Mutex::new(Edit {
                history: History::default(),
                aspect: None,
                before_auto: Default::default(),
                grab: None,
                straightened: None,
            }),
            preview: Mutex::new((Pipeline::new(input), None)),
        })
    }

    pub fn state(&self) -> EditState {
        self.state_of(&self.edit())
    }

    pub fn undo(&self) -> EditState {
        self.change(|edit| {
            edit.history.undo();
        })
    }

    pub fn redo(&self) -> EditState {
        self.change(|edit| {
            edit.history.redo();
        })
    }

    /// Switch Auto Exposure or Auto White Balance on, or off again where the photo holds its
    /// values, which puts back what they replaced.
    pub fn auto(&self, white_balance: bool) -> EditState {
        self.change(|edit| {
            let i = usize::from(white_balance);
            let from = match self.holds_auto(edit.history.params())[i] {
                true => edit.before_auto[i].clone(),
                false => {
                    edit.before_auto[i] = edit.history.params().clone();
                    self.auto.clone()
                }
            };
            edit.history.change("auto", |p| match white_balance {
                true => p.white_balance = from.white_balance,
                false => p.exposure = from.exposure,
            });
        })
    }

    /// Lay the look at `index` of [`looks`] in place of those on, or take it off where it is on.
    pub fn look(&self, index: u32) -> EditState {
        self.change(|edit| edit.history.look(index as usize))
    }

    /// Turn the photo a quarter, clockwise or not.
    pub fn turn(&self, clockwise: bool) -> EditState {
        self.change(|edit| {
            let turn = |p: &mut Params| p.geometry = p.geometry.turned(clockwise);
            edit.history.change("turn", turn);
        })
    }

    /// Mirror the photo left to right, or top to bottom.
    pub fn mirror(&self, horizontal: bool) -> EditState {
        self.change(|edit| {
            let mirror = |p: &mut Params| p.geometry = p.geometry.mirrored(horizontal);
            edit.history.change("turn", mirror);
        })
    }

    /// Hold the crop to the aspect at `index` of [`aspects`] and fit it to that, or let it free.
    pub fn aspect(&self, index: u32) -> EditState {
        self.change(|edit| {
            let geometry = edit.history.params().geometry;
            let aspect = crop::ASPECTS[index as usize].1;
            let crop = aspect.map(|aspect| crop::fitted(self.size, &geometry, aspect));
            edit.aspect = crop.map(|c| (index, crop::ratio(self.size, &geometry, c)));
            if let Some(crop) = crop {
                edit.history
                    .change("aspect", |p| self.crop_to(&mut p.geometry, crop));
            }
        })
    }

    /// Straighten by `degrees` clockwise in all, one step until [`lift`](Self::lift). The crop
    /// keeps inside the photo as it turns, from where it lay as the step began.
    pub fn straighten(&self, degrees: f32) -> EditState {
        let mut edit = self.edit();
        // The whole photo has no crop to turn within, unless an aspect is held.
        let geometry = edit.history.params().geometry;
        let held = self
            .held_aspect(&edit)
            .map(|_| crop::of(self.size, &geometry));
        let from = *edit.straightened.get_or_insert(held.or(geometry.crop));
        edit.history.change("straighten", |p| {
            p.geometry.straighten = degrees.clamp(-45.0, 45.0);
            if let Some(from) = from {
                let crop = crop::inside(from, crop::region(self.size, &p.geometry));
                self.crop_to(&mut p.geometry, crop);
            }
        });
        self.state_of(&edit)
    }

    /// Take hold of the crop where a finger lands at `x`, `y` of the uncropped photo drawn `width`
    /// by `height`, an edge or a corner within `reach` or the whole of it from inside. The answer
    /// is whether there was anything to hold.
    pub fn grab(&self, x: f32, y: f32, width: f32, height: f32, reach: f32) -> bool {
        let mut edit = self.edit();
        edit.history.end_step();
        let geometry = edit.history.params().geometry;
        let from = crop::of(self.size, &geometry);
        let [l, t, r, b] = crop::shown(self.size, &geometry, from);
        let drawn = [l * width, t * height, r * width, b * height].map(f64::from);
        let (at, near) = ((f64::from(x), f64::from(y)), f64::from(reach));
        let locked = self.held_aspect(&edit).is_some();
        edit.grab = crop::grabbed(drawn, at, near, locked).map(|edges| Grab {
            edges,
            from,
            size: [width, height].map(f64::from),
            // Two reaches, so its edges stay apart for the finger.
            least: 2.0 * near,
            before: edit.history.clone(),
        });
        edit.grab.is_some()
    }

    /// Move what [`grab`](Self::grab) holds by `dx`, `dy` in all since then, all of it one step
    /// until [`lift`](Self::lift).
    pub fn drag(&self, dx: f32, dy: f32) -> EditState {
        let mut edit = self.edit();
        let aspect = self.held_aspect(&edit).map(|(_, ratio)| ratio);
        if let Some(grab) = &edit.grab {
            let [w, h] = grab.size;
            let crop = crop::dragged(
                self.size,
                &edit.history.params().geometry,
                grab.from,
                grab.edges,
                [f64::from(dx) / w, f64::from(dy) / h],
                [grab.least / w, grab.least / h],
                aspect,
            );
            edit.history
                .change("crop", |p| self.crop_to(&mut p.geometry, crop));
        }
        self.state_of(&edit)
    }

    /// Put the crop and the steps back as [`grab`](Self::grab) found them, since the finger was
    /// the first of a pinch. A [`drag`](Self::drag) back to nothing would let a crop grow that is
    /// smaller than a finger can make it.
    pub fn let_go(&self) -> EditState {
        let mut edit = self.edit();
        if let Some(grab) = edit.grab.take() {
            edit.history = grab.before;
        }
        self.state_of(&edit)
    }

    /// The finger lifted, which ends the step under way.
    pub fn lift(&self) -> EditState {
        self.change(|_| {})
    }

    /// The bytes the largest render takes.
    pub fn room(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1) * 4
    }

    /// Render the preview as it stands now, `uncropped` as the crop tool shows it, or the photo as
    /// it was opened, as a [`Picture`]'s pixels into the buffer at the address `into`. `None` where
    /// that is what the last render made.
    ///
    /// The buffer is the caller's, [`room`](Self::room) bytes long, and stays its own and untouched
    /// until this answers. UniFFI has no way to lend one, and a [`Picture`] is written byte by byte
    /// and copied again on either side, which took a fifth of the time a look takes to show.
    pub fn render(&self, original: bool, uncropped: bool, into: u64) -> Option<Rendered> {
        let mut preview = lock(&self.preview);
        // Read once the last render is done, so what was asked for meanwhile is skipped over.
        let mut params = self.edit().history.params().clone();
        if original {
            params = Params::default();
        }
        if uncropped {
            params.geometry.crop = None;
        }
        let (pipeline, last) = &mut *preview;
        if last.as_ref() == Some(&params) {
            return None;
        }
        let Picture {
            width,
            height,
            rgba,
        } = Picture::of(pipeline.render(&params));
        assert!(rgba.len() as u64 <= self.room(), "a render never grows");
        // SAFETY: the caller lends `room` bytes at `into` for the length of this call, as many as
        // were just checked to be enough, and `rgba` is a buffer of our own.
        unsafe { std::ptr::copy_nonoverlapping(rgba.as_ptr(), into as *mut u8, rgba.len()) };
        *last = Some(params);
        Some(Rendered { width, height })
    }

    /// The photo small as a tap on each of [`looks`] would make it, or as it is under one it holds.
    /// `None` where that is what the last call made, as after a tap on one of them.
    pub fn look_previews(&self) -> Option<Vec<Picture>> {
        let mut small = lock(&self.small);
        let (small, last) = &mut *small;
        let history = self.edit().history.clone();
        let now: Vec<Params> = (develop::looks().iter().enumerate())
            .map(|(i, look)| {
                let mut history = history.clone();
                if !look.holds(history.params()) {
                    history.look(i);
                }
                history.params().clone()
            })
            .collect();
        if *last == now {
            return None;
        }
        let made = |params| Picture::of(Pipeline::new(small.clone()).render(params));
        let pictures = now.iter().map(made).collect();
        *last = now;
        Some(pictures)
    }

    /// Whether colibri writes the photo's format, so [`overwrite`](Self::overwrite) can.
    pub fn overwritable(&self) -> bool {
        Format::over(&self.path).is_some()
    }

    /// Save the edits as a JPEG in the folder `edited` beside the photo under the photo's name,
    /// as the desktop's Save As proposes, or under the first of `-1`, `-2` … that is free, as an
    /// import names a photo. The answer is the copy's path.
    pub fn save_copy(&self) -> Answer<String> {
        let opts = ExportOptions::default();
        let beside = self.path.parent().unwrap_or(Path::new(""));
        // A copy edited again goes beside itself.
        let folder = match beside.file_name().is_some_and(|name| name == EDITED) {
            true => beside.to_path_buf(),
            false => beside.join(EDITED),
        };
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = opts.format.extensions()[0];
        export::fits_memory(&self.path)?;
        std::fs::create_dir_all(&folder).map_err(|e| Error::io(folder.display(), e))?;
        let params = self.edit().history.params().clone();
        let mut n = 0;
        loop {
            let dest = folder.join(match n {
                0 => format!("{stem}.{ext}"),
                n => format!("{stem}-{n}.{ext}"),
            });
            n += 1;
            if export::taken(&dest) {
                continue;
            }
            match export::export(&self.path, &params, &dest, &opts) {
                // Another tool took the name during the render.
                Err(Error::Exists(_)) => {}
                saved => {
                    saved?;
                    self.edit().history.saved(&params);
                    return Ok(dest.display().to_string());
                }
            }
        }
    }

    /// Save the edits over the photo in its own format, unless it changed on disk since it was
    /// opened. The editor has nothing more to say of the photo then, so it is closed after.
    pub fn overwrite(&self) -> Answer<()> {
        let format = Format::over(&self.path)
            .ok_or_else(|| Error::Encode("colibri cannot write its format yet".into()))?;
        export::fits_memory(&self.path)?;
        let opts = ExportOptions {
            format,
            overwrite: true,
            ..ExportOptions::default()
        };
        let params = self.edit().history.params().clone();
        // The export watches the file from here on itself.
        fs::check(&self.path, self.etag)?;
        export::export(&self.path, &params, &self.path, &opts)?;
        self.edit().history.saved(&params);
        Ok(())
    }
}

impl PhotoEditor {
    fn edit(&self) -> MutexGuard<'_, Edit> {
        lock(&self.edit)
    }

    /// `change` as a step of its own.
    fn change(&self, change: impl FnOnce(&mut Edit)) -> EditState {
        let mut edit = self.edit();
        edit.history.end_step();
        change(&mut edit);
        edit.history.end_step();
        (edit.grab, edit.straightened) = (None, None);
        self.state_of(&edit)
    }

    fn state_of(&self, edit: &Edit) -> EditState {
        let params = edit.history.params();
        let (can_undo, can_redo) = edit.history.can();
        let [auto_exposure, auto_white_balance] = self.holds_auto(params);
        let crop = crop::of(self.size, &params.geometry);
        let [left, top, right, bottom] = crop::shown(self.size, &params.geometry, crop);
        EditState {
            can_undo,
            can_redo,
            unsaved: edit.history.unsaved(),
            auto_exposure,
            auto_white_balance,
            looks: develop::looks().iter().map(|l| l.holds(params)).collect(),
            aspect: self.held_aspect(edit).map_or(0, |(index, _)| index),
            straighten: params.geometry.straighten,
            crop: CropBox {
                left,
                top,
                right,
                bottom,
            },
        }
    }

    /// Whether `params` hold what each automatic fix sets, which one that finds nothing to fix
    /// never says.
    fn holds_auto(&self, params: &Params) -> [bool; 2] {
        let none = Params::default();
        let (exposure, balance) = (self.auto.exposure, self.auto.white_balance);
        [
            params.exposure == exposure && exposure != none.exposure,
            params.white_balance == balance && balance != none.white_balance,
        ]
    }

    /// Crop `geometry` to `crop`, or not at all where that is the whole photo, which is no edit.
    fn crop_to(&self, geometry: &mut Geometry, crop: Crop) {
        let shown = crop::shown(self.size, geometry, crop);
        let whole =
            (shown.iter().zip([0.0, 0.0, 1.0, 1.0])).all(|(at, edge)| (at - edge).abs() < 1e-5);
        geometry.crop = (!whole).then_some(crop);
    }

    /// The aspect chosen and its ratio while the crop still has it, either way round as a turn
    /// leaves it, and none after an undo of it.
    fn held_aspect(&self, edit: &Edit) -> Option<(u32, f32)> {
        let geometry = &edit.history.params().geometry;
        let now = crop::ratio(self.size, geometry, crop::of(self.size, geometry));
        (edit.aspect).filter(|(_, held)| {
            [now / held, now * held]
                .iter()
                .any(|r| (r - 1.0).abs() < 0.01)
        })
    }
}

/// `mutex` locked, past a panic too, which has already told of itself.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ColibriError;
    use colibri_core::develop::geometry::frame_size;

    /// The core's fixture, a real camera JPEG turned by its Orientation, in a folder of its own.
    fn photo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("IMG_0104.JPG");
        let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/core");
        std::fs::copy(core.join("tests/fixtures/IMG_0104.JPG"), &photo).unwrap();
        (dir, photo)
    }

    fn open(photo: &Path) -> Answer<PhotoEditor> {
        PhotoEditor::open(photo.display().to_string(), 512)
    }

    fn params(editor: &PhotoEditor) -> Params {
        editor.edit().history.params().clone()
    }

    fn reason<T>(answer: Answer<T>) -> String {
        let Err(ColibriError::Failed { reason }) = answer else {
            panic!("not refused");
        };
        reason
    }

    /// Every tool's edit saved from the phone is byte for byte what `colibri-cli edit` makes of the
    /// same values, and the second copy leaves the first and a file of the next name alone.
    #[test]
    fn a_copy_is_what_the_command_line_saves_and_never_lands_on_a_file() {
        let (dir, photo) = photo();
        let editor = open(&photo).unwrap();
        editor.auto(true);
        editor.look(3);
        editor.turn(true);
        editor.aspect(2);
        editor.straighten(3.5);
        editor.lift();
        let toml = dir.path().join("params.toml");
        std::fs::write(&toml, toml::to_string(&params(&editor)).unwrap()).unwrap();
        assert!(editor.state().unsaved);

        let edited = dir.path().join("edited");
        std::fs::create_dir(&edited).unwrap();
        std::fs::write(edited.join("IMG_0104-1.jpg"), "mine").unwrap();
        let first = PathBuf::from(editor.save_copy().unwrap());
        assert_eq!(first, edited.join("IMG_0104.jpg"));
        assert!(!editor.state().unsaved);
        let ours = std::fs::read(&first).unwrap();
        editor.look(3);
        let second = PathBuf::from(editor.save_copy().unwrap());
        assert_eq!(second, edited.join("IMG_0104-2.jpg"));
        assert_eq!(
            std::fs::read(edited.join("IMG_0104-1.jpg")).unwrap(),
            b"mine"
        );
        assert_eq!(std::fs::read(&first).unwrap(), ours);
        // One edited again goes beside itself.
        let again = open(&first).unwrap();
        assert_eq!(
            again.save_copy().unwrap(),
            edited.join("IMG_0104-3.jpg").display().to_string()
        );

        let out = dir.path().join("cli");
        let cli = std::process::Command::new(env!("CARGO"))
            .args(["run", "--quiet", "--package", "colibri-cli", "--", "edit"])
            .arg(&photo)
            .arg("--params")
            .arg(&toml)
            .arg("--out")
            .arg(&out)
            .output()
            .unwrap();
        assert!(
            cli.status.success(),
            "{}",
            String::from_utf8_lossy(&cli.stderr)
        );
        assert!(
            std::fs::read(out.join("IMG_0104.jpg")).unwrap() == ours,
            "colibri-cli saved something else"
        );
    }

    #[test]
    fn an_undo_brings_back_the_same_params() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        let steps: [&dyn Fn() -> EditState; 6] = [
            &|| editor.auto(false),
            &|| editor.look(1),
            &|| editor.aspect(2),
            &|| {
                // A drag of the dial, its crop following, is one step.
                editor.straighten(10.0);
                editor.straighten(20.0);
                editor.lift()
            },
            &|| editor.mirror(true),
            &|| {
                assert!(editor.grab(200.0, 200.0, 400.0, 400.0, 24.0));
                editor.drag(0.0, 5.0);
                editor.drag(0.0, 10.0);
                editor.lift()
            },
        ];
        let mut stood = vec![params(&editor)];
        for step in steps {
            assert!(step().can_undo);
            stood.push(params(&editor));
            assert_ne!(stood[stood.len() - 1], stood[stood.len() - 2]);
        }
        for before in stood.iter().rev().skip(1) {
            editor.undo();
            assert_eq!(params(&editor), *before);
        }
        assert!(!editor.state().can_undo && !editor.state().unsaved);
        for after in &stood[1..] {
            editor.redo();
            assert_eq!(params(&editor), *after);
        }
    }

    /// A drag that ends where it began, or has no room to move the crop, leaves nothing to undo.
    #[test]
    fn a_drag_away_and_back_is_no_step() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        editor.aspect(2);
        editor.straighten(20.0);
        let stood = (editor.lift(), params(&editor));
        editor.undo();
        editor.redo();
        editor.straighten(-10.0);
        editor.straighten(20.0);
        assert_eq!((editor.lift(), params(&editor)), stood, "the dial");
        for by in [[(0.0, 30.0), (0.0, 0.0)], [(10.0, 0.0), (30.0, 0.0)]] {
            assert!(editor.grab(200.0, 200.0, 400.0, 400.0, 24.0));
            for (dx, dy) in by {
                editor.drag(dx, dy);
            }
            assert_eq!(
                (editor.lift(), params(&editor)),
                stood,
                "the crop by {by:?}"
            );
        }
        editor.undo();
        editor.undo();
        assert!(!editor.state().can_undo);
    }

    /// A crop left as the whole photo, moved about or held to the photo's own aspect, is no edit.
    #[test]
    fn a_crop_of_the_whole_photo_is_none() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        let drag = |x, y, dx, dy| {
            assert!(editor.grab(x, y, 400.0, 400.0, 24.0));
            editor.drag(dx, dy);
            let state = editor.lift();
            (state.can_undo, state.unsaved)
        };
        assert_eq!(drag(200.0, 200.0, 30.0, -40.0), (false, false), "moved");
        assert_eq!(drag(400.0, 400.0, 30.0, 30.0), (false, false), "widened");
        let own = editor.aspect(1);
        assert_eq!((own.aspect, own.can_undo, own.unsaved), (1, false, false));
        assert_eq!(editor.straighten(5.0).aspect, 1, "held as it turns");
        assert!(!editor.straighten(0.0).unsaved);
        editor.undo();
        assert_eq!(drag(400.0, 400.0, -80.0, -80.0), (true, true), "cropped");
    }

    /// The crop box stays on the photo shown while it is straightened, and comes back as the dial
    /// does before the finger lifts.
    #[test]
    fn a_crop_keeps_inside_the_photo_as_it_is_straightened() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        let square = editor.aspect(2);
        assert_eq!(square.aspect, 2);
        for degrees in [5.0, -30.0, 45.0] {
            let CropBox {
                left,
                top,
                right,
                bottom,
            } = editor.straighten(degrees).crop;
            assert!(left > -1e-3 && top > -1e-3 && right < 1.001 && bottom < 1.001);
            assert_eq!(editor.state().aspect, 2, "still square at {degrees}");
            // What is saved is the box as it lies on the screen, which the geometry stage would
            // shrink where it left the photo.
            let mut params = params(&editor);
            let saved = frame_size(editor.size.0, editor.size.1, &params.geometry);
            params.geometry.crop = None;
            let shown = frame_size(editor.size.0, editor.size.1, &params.geometry);
            let width = (right - left) * shown.0 as f32;
            assert!((width - saved.0 as f32).abs() < 1.5, "{width} {saved:?}");
        }
        assert_eq!(editor.straighten(0.0).crop, square.crop);
    }

    /// A tap on an automatic fix that is on puts back what it replaced.
    #[test]
    fn an_automatic_fix_goes_on_and_off() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        editor.look(1);
        let warm = params(&editor);
        let on = editor.auto(true);
        assert!(on.auto_white_balance && !on.auto_exposure && !on.looks[1]);
        assert!(!editor.auto(true).auto_white_balance);
        assert_eq!(params(&editor), warm);
    }

    #[test]
    fn an_overwrite_refuses_a_photo_changed_since_it_was_opened() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        editor.look(0);
        let theirs = [&std::fs::read(&photo).unwrap()[..], b"theirs"].concat();
        std::fs::write(&photo, &theirs).unwrap();
        assert_eq!(
            reason(editor.overwrite()),
            "the file changed on disk since it was read"
        );
        assert!(std::fs::read(&photo).unwrap() == theirs);
        assert!(editor.state().unsaved);

        let editor = open(&photo).unwrap();
        editor.look(0);
        assert!(editor.overwritable());
        editor.overwrite().unwrap();
        assert!(std::fs::read(&photo).unwrap() != theirs);
    }

    #[test]
    fn a_raw_a_video_and_a_format_without_a_decoder_are_refused() {
        let (dir, photo) = photo();
        let dng =
            colibri_core::testing::dng(&std::fs::read(photo).unwrap(), 1, "2026:12:24 10:00:00");
        let heic = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";
        for (name, bytes) in [
            ("raw.DNG", &dng[..]),
            ("clip.mp4", b"video"),
            ("phone.heic", heic),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let ext = name.split('.').next_back().unwrap().to_uppercase();
            assert_eq!(
                reason(open(&path)),
                format!("{}: {ext} files are not supported yet", path.display())
            );
        }
    }

    /// Nothing is rendered again where nothing changed, as a crop dragged under the crop tool, and
    /// the original comes back at the size it was opened.
    #[test]
    fn a_render_is_made_only_where_the_picture_changes() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        let render = |original, uncropped| {
            let mut buffer = vec![0u8; editor.room() as usize];
            let size = editor.render(original, uncropped, buffer.as_mut_ptr() as u64)?;
            Some((size, buffer))
        };
        let whole = render(false, true).unwrap();
        assert!(whole.1.chunks(4).all(|p| p[3] == 255), "all of it filled");
        editor.aspect(2);
        assert!(render(false, true).is_none());
        let (square, _) = render(false, false).unwrap();
        assert_eq!(square.width, square.height);
        assert!(render(true, false).unwrap() == whole);
        assert_eq!(editor.look_previews().unwrap().len(), looks().len());
        editor.look(1);
        assert!(editor.look_previews().is_none(), "a look replaces another");
        editor.auto(false);
        assert!(editor.look_previews().is_some());
    }

    /// A finger that dragged the crop and turns out to be the first of a pinch leaves the crop, the
    /// steps to undo and what there was to redo as it found them.
    #[test]
    fn a_pinch_leaves_the_crop_as_the_first_finger_found_it() {
        let (_dir, photo) = photo();
        let editor = open(&photo).unwrap();
        editor.aspect(2);
        editor.mirror(true);
        editor.undo();
        let stood = (editor.state(), params(&editor));
        assert!(editor.grab(200.0, 200.0, 400.0, 400.0, 24.0));
        editor.drag(0.0, 5.0);
        assert_ne!(params(&editor), stood.1);
        assert_eq!((editor.let_go(), params(&editor)), stood);
        assert_eq!(editor.lift(), stood.0, "the fingers lifted");
        assert!(editor.redo().can_undo && !editor.state().can_redo);
    }
}
