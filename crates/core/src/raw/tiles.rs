//! The tiles of a DNG from before version 1.1, whose lossless JPEG rawler 0.8 misreads.
//!
//! A difference of 16 bits is always 32768 in a lossless JPEG, so none of them are stored behind
//! its length, but such a DNG stores them all the same, and a YIAC 3 the difference itself, larger
//! than 32767, as dcraw reads it. rawler takes them for what follows, so the rest of a tile comes
//! out in one flat colour.

use rawler::decompressors::ljpeg::huffman::HuffTable;
use rawler::formats::tiff::IFD;
use rawler::pumps::{BitPump as _, BitPumpJPEG};
use rawler::tags::TiffCommonTag;
use rayon::prelude::*;

/// Read the samples of the raw picture in the DNG `file` that `ifd` describes anew into `data`,
/// which rawler read them into. `None`, and `data` as it was, for a picture that is no lossless
/// JPEG in tiles, lies on a table `data` was taken off, or is predicted as no such DNG tried is.
///
/// Its tiles take no more memory than rawler has just held them all in, whose number it checked.
pub(super) fn read_anew(file: &[u8], ifd: &IFD, data: &mut [u16]) -> Option<()> {
    let value = |tag: TiffCommonTag, i: usize| Some(ifd.get_entry(tag)?.force_usize(i));
    // rawler reads a picture that names strips too by those, and never looks at its tiles.
    let other = [TiffCommonTag::Linearization, TiffCommonTag::StripOffsets];
    if value(TiffCommonTag::Compression, 0)? != 7 || other.iter().any(|&tag| ifd.has_entry(tag)) {
        return None;
    }
    let samples = value(TiffCommonTag::SamplesPerPixel, 0)?;
    let stride = value(TiffCommonTag::ImageWidth, 0)? * samples;
    let across = value(TiffCommonTag::TileWidth, 0)? * samples;
    let down = value(TiffCommonTag::TileLength, 0)?;
    let tiles = (0..ifd.get_entry(TiffCommonTag::TileOffsets)?.count() as usize)
        .into_par_iter()
        .map(|i| {
            let jpeg = file.get(value(TiffCommonTag::TileOffsets, i)?..)?;
            let jpeg = jpeg.get(..value(TiffCommonTag::TileByteCounts, i)?)?;
            lossless(jpeg, across * down)
        })
        .collect::<Option<Vec<_>>>()?;
    let columns = stride.div_ceil(across);
    for (i, tile) in tiles.iter().enumerate() {
        let rows = data.chunks_exact_mut(stride).skip(i / columns * down);
        for (row, line) in rows.zip(tile.chunks_exact(across)) {
            let row = &mut row[i % columns * across..];
            // The last tile of a row may reach past the picture.
            let width = row.len().min(across);
            row[..width].copy_from_slice(&line[..width]);
        }
    }
    Some(())
}

/// The `samples` of a lossless `jpeg`, each predicted by the one before it of its component, the
/// only way read here, with the 16 bits stored behind a length of 16. `None` for a frame of any
/// other number, before room is made for what it claims.
fn lossless(jpeg: &[u8], samples: usize) -> Option<Vec<u16>> {
    let mut tables = [const { None }; 4];
    let (mut frame, mut at) = (&jpeg[..0], 2);
    let scan = loop {
        let [0xFF, marker, hi, lo] = *jpeg.get(at..)?.first_chunk()? else {
            return None;
        };
        let end = at + 2 + usize::from(u16::from_be_bytes([hi, lo]));
        let mut segment = jpeg.get(at + 4..end)?;
        at = end;
        match marker {
            0xC3 => frame = segment,
            // How many codes there are of each length up to 16, and then what each stands for.
            0xC4 => {
                while let Some((&[id, ref counts @ ..], rest)) = segment.split_first_chunk::<17>() {
                    let (mut bits, mut values) = ([0; 17], [0; 256]);
                    (bits[1..].iter_mut().zip(counts)).for_each(|(to, &n)| *to = u32::from(n));
                    let codes = bits.iter().sum::<u32>() as usize;
                    let (own, rest) = rest.split_at_checked(codes)?;
                    (values.iter_mut().zip(own)).for_each(|(to, &v)| *to = u32::from(v));
                    *tables.get_mut(usize::from(id))? = HuffTable::new(bits, values, true).ok();
                    segment = rest;
                }
            }
            0xDA => break segment,
            _ => {}
        }
    };
    let &[bits, h1, h0, w1, w0, n, ..] = frame else {
        return None;
    };
    let n = usize::from(n);
    let [height, width] = [[h1, h0], [w1, w0]].map(|side| usize::from(u16::from_be_bytes(side)));
    let table = |c: usize| tables[usize::from(*scan.get(2 + 2 * c)? >> 4 & 3)].as_ref();
    let tables = (0..n).map(table).collect::<Option<Vec<_>>>()?;
    let stride = width * n;
    if *scan.get(1 + 2 * n)? != 1 || stride * height != samples {
        return None;
    }
    let mut pump = BitPumpJPEG::new(&jpeg[at..]);
    let mut out = vec![0u16; samples];
    for i in 0..out.len() {
        let before = match (i / stride, i % stride) {
            (0, x) if x < n => 1 << (bits - 1),
            (_, x) if x < n => out[i - stride],
            _ => out[i - n],
        };
        let (_, len, _) = tables[i % n].huff_len(&mut pump);
        let stored = pump.get_bits(len.into());
        // A difference below 0 is stored less one, its first bit 0.
        let below = len > 0 && stored >> (len - 1) == 0;
        let less = if below { (1u32 << len) - 1 } else { 0 };
        out[i] = before.wrapping_add(stored.wrapping_sub(less) as u16);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::formats::tiff::{GenericTiffReader, reader::TiffReader as _};

    /// A picture of 3 × 2 in two tiles of 2 × 2, whose first tile starts black, so its first
    /// difference is of 16 bits, and goes on to one past 32767.
    #[test]
    fn a_difference_of_16_bits_is_read_with_the_bits_behind_it() {
        // Codes of one, two and three bits for differences of none, of 1 bit and of 16.
        let jpeg = |scan: &[u8]| {
            let head = b"\xff\xd8\xff\xc3\0\x0b\x10\0\x02\0\x02\x01\0\x11\0\
                \xff\xc4\0\x16\0\x01\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\x10\
                \xff\xda\0\x08\x01\0\0\x01\0\0";
            [head, scan, b"\xff\xd9"].concat()
        };
        // 110 and 1000 0000 0000 0000 for black, 10 1 for one more, 110 and 1100 0000 0000 0000
        // for 49152 more, 0 for the same again.
        let first = jpeg(&[0xD0, 0x00, 0x17, 0x60, 0x00, 0x00]);
        // 10 1, 0, 0, 0 from the middle grey a tile starts at.
        let second = jpeg(&[0b1010_0011]);
        let at = 256u32;
        let entries = [
            [256, 3],
            [257, 2],
            [259, 7],
            [277, 1],
            [322, 2],
            [323, 2],
            [324, 160],
            [325, 168],
        ];
        let mut file = b"MM\0*\0\0\0\x08\0\x08".to_vec();
        for [tag, value] in entries {
            let count = if tag >= 324 { 2u32 } else { 1 };
            file.extend(
                [
                    &[(tag >> 8) as u8, tag as u8, 0, 4][..],
                    &count.to_be_bytes(),
                ]
                .concat(),
            );
            file.extend((value as u32).to_be_bytes());
        }
        file.resize(160, 0);
        let lengths = [first.len() as u32, second.len() as u32];
        for value in [at, at + lengths[0], lengths[0], lengths[1]] {
            file.extend(value.to_be_bytes());
        }
        file.resize(at as usize, 0);
        file.extend([first, second].concat());
        let tiff = GenericTiffReader::new_with_buffer(&file, 0, 0, None).unwrap();
        let mut data = [7; 6];
        read_anew(&file, tiff.root_ifd(), &mut data).unwrap();
        assert_eq!(data, [0, 1, 32769, 49152, 49152, 32769]);
        // A frame that claims more than its tile holds is refused, as here one of 65535 rows.
        file[at as usize + 7..][..2].fill(0xFF);
        assert_eq!(read_anew(&file, tiff.root_ifd(), &mut data), None);
    }
}
