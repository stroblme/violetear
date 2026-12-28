//! What stands in for a photo until its decode lands, drawn where the photo will be: the preview a
//! camera filed beside its JPEG, as sharp as that is, and the thumbnail the grid holds of it until
//! that is read, or else the one in the cache, blurred.
//!
//! The preview and the cache are read on a worker beside the decode, and no thumbnail is made for
//! it. Of a photo in a library elsewhere only what this machine holds already stands in, so nothing
//! is fetched for it (`Source::held_file`).

use crate::decodes::{self, Dropped, srgb_texture};
use crate::item::Item;
use crate::source::Source;
use crate::work::off_thread;
use gtk::prelude::*;
use gtk::{gdk, graphene};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use violetear_core::{Kind, decode, thumb};

/// A stand-in as the view draws it.
pub struct StandIn {
    /// The picture at the size of the preview the photo's decode will have, so a view lays it out
    /// as it lays out the photo.
    pub paintable: gdk::Paintable,
    pub size: (f64, f64),
    /// The photo's upright size in its file, which a zoom counts in.
    pub full: (i32, i32),
    /// Whether it is a thumbnail, which is drawn blurred.
    pub blurred: bool,
    /// The picture as it was given, which `VIOLETEAR_BENCH_LOADING` knows it by.
    #[cfg(feature = "bench")]
    pub texture: gdk::Texture,
}

impl StandIn {
    /// `texture` in place of `item`, whose preview is decoded at most `edge` pixels either way,
    /// `None` where the size of its file is not known.
    pub fn new(item: &Item, texture: &gdk::Texture, blurred: bool, edge: u32) -> Option<StandIn> {
        let full = decodes::upright(&item.photo().exif)?;
        let (w, h) = decode::fit(full.0 as u32, full.1 as u32, edge);
        let snapshot = gtk::Snapshot::new();
        snapshot.append_texture(texture, &graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
        let size = graphene::Size::new(w as f32, h as f32);
        Some(StandIn {
            paintable: snapshot.to_paintable(Some(&size))?,
            size: (f64::from(w), f64::from(h)),
            full,
            blurred,
            #[cfg(feature = "bench")]
            texture: texture.clone(),
        })
    }
}

/// Read on a worker what stands in for `item`, unless `dropped` by then, and whether it is a
/// thumbnail: its embedded preview, or else its thumbnail in the cache where `thumbnail` asks.
pub async fn read(
    source: Arc<Source>,
    item: &Item,
    thumbnail: bool,
    dropped: Dropped,
) -> Option<(gdk::Texture, bool)> {
    let (rel, jpeg) = (item.rel(), item.photo().kind == Kind::Image);
    off_thread("stand-in", move || {
        if dropped.load(Ordering::Relaxed) {
            return None;
        }
        let file = jpeg.then(|| source.held_file(&rel)).flatten();
        if let Some(rgba) = file.and_then(|path| thumb::embedded(&path)) {
            let (w, h) = rgba.dimensions();
            return Some((srgb_texture(w, h, rgba.into_raw()), false));
        }
        let held = thumbnail.then(|| source.held_thumbnail(&rel))??;
        Some((gdk::Texture::from_filename(held).ok()?, true))
    })
    .await?
}
