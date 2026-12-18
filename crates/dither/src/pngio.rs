//! A mask as a PNG: 1 bit per pixel, two palette entries, the first fully transparent and the
//! second fully opaque. Nothing in between, so the image is one colour or nothing.
//!
//! The UI uses these as CSS `mask-image` with a `background-color`, so only the transparency
//! counts there and one file serves every theme; the colour stored is only what a viewer shows.

use crate::dither::Mask;

/// The PNG bytes for `mask`, its set pixels in `rgb`.
pub fn encode(mask: &Mask, rgb: [u8; 3]) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, mask.width() as u32, mask.height() as u32);
        enc.set_color(png::ColorType::Indexed);
        enc.set_depth(png::BitDepth::One);
        enc.set_palette(vec![0, 0, 0, rgb[0], rgb[1], rgb[2]]);
        enc.set_trns(vec![0u8, 255]);
        enc.set_compression(png::Compression::High);
        enc.set_filter(png::Filter::NoFilter);
        let mut writer = enc.write_header()?;
        writer.write_image_data(&mask.packed_rows())?;
        writer.finish()?;
    }
    Ok(out)
}

/// The pixels of a PNG as (width, height, alpha of each pixel): for checking what was written.
pub fn decode_alpha(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), png::DecodingError> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = dec.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf)?;
    let channels = info.color_type.samples();
    let alpha = buf[..info.buffer_size()]
        .chunks(channels)
        .map(|px| px[channels - 1])
        .collect();
    Ok((info.width as usize, info.height as usize, alpha))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dither::floyd_steinberg, field::Field};

    #[test]
    fn round_trips_as_one_bit_alpha() {
        let mask = floyd_steinberg(
            &Field::from_fn(37, 23, |x, y| (x + y) / 60.0),
            Default::default(),
        );
        let bytes = encode(&mask, [84, 108, 80]).unwrap();
        let (w, h, alpha) = decode_alpha(&bytes).unwrap();
        assert_eq!((w, h), (37, 23));
        assert!(
            alpha.iter().all(|&a| a == 0 || a == 255),
            "only clear or solid pixels"
        );
        for y in 0..h {
            for x in 0..w {
                assert_eq!(alpha[y * w + x] == 255, mask.get(x, y));
            }
        }
        let info = png::Decoder::new(std::io::Cursor::new(&bytes))
            .read_info()
            .unwrap()
            .info()
            .clone();
        assert_eq!(info.bit_depth, png::BitDepth::One);
        assert_eq!(info.color_type, png::ColorType::Indexed);
    }
}
