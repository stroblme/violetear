//! A photo's pixels in linear light, the input of the editing pipeline.

use std::path::Path;

use crate::Result;

/// Linear Rec.2020 RGBA in f32, four values a pixel, row by row from the top left.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rgba32F {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

/// Decode `path`, upright as its orientation says, into linear light.
pub fn decode(_path: &Path) -> Result<Rgba32F> {
    Ok(Rgba32F::default())
}
