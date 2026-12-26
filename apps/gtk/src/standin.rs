//! What stands in for a photo until its decode lands: the thumbnail the grid holds of it, blurred,
//! drawn where the photo will be.

use crate::decodes;
use crate::item::Item;
use colibri_core::decode;
use gtk::prelude::*;
use gtk::{gdk, graphene};

/// A stand-in as the view draws it.
pub struct StandIn {
    /// The picture at the size of the preview the photo's decode will have, so a view lays it out
    /// as it lays out the photo.
    pub paintable: gdk::Paintable,
    pub size: (f64, f64),
    /// The photo's upright size in its file, which a zoom counts in.
    pub full: (i32, i32),
    /// The picture as it was given, which `COLIBRI_BENCH_LOADING` knows it by.
    #[cfg(feature = "bench")]
    pub texture: gdk::Texture,
}

impl StandIn {
    /// `texture` in place of `item`, whose preview is decoded at most `edge` pixels either way,
    /// `None` where the size of its file is not known.
    pub fn new(item: &Item, texture: &gdk::Texture, edge: u32) -> Option<StandIn> {
        let full = decodes::upright(&item.photo().exif)?;
        let (w, h) = decode::fit(full.0 as u32, full.1 as u32, edge);
        let snapshot = gtk::Snapshot::new();
        snapshot.append_texture(texture, &graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
        let size = graphene::Size::new(w as f32, h as f32);
        Some(StandIn {
            paintable: snapshot.to_paintable(Some(&size))?,
            size: (f64::from(w), f64::from(h)),
            full,
            #[cfg(feature = "bench")]
            texture: texture.clone(),
        })
    }
}
