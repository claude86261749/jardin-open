//! Floyd–Steinberg error diffusion: a field becomes a 1-bit mask whose local share of set
//! pixels follows the field's value.
//!
//! Each pixel is set when its value (plus the error passed on to it) is at least ½; what that
//! rounding got wrong is handed on to the pixels not visited yet: 7/16 to the next one in the
//! row, 3/16, 5/16 and 1/16 to the three below. No error is lost inside the image, so the
//! density of the mask follows the field, and nothing is random: the same field always gives
//! the same mask.
//!
//! In very light areas plain error diffusion sets its first pixels all along one line, where
//! the carried error first reaches ½. [`Options::jitter`] moves the threshold a little for each
//! pixel (from a seeded generator, so still the same every time), which scatters them; the
//! error is still measured from the real value, so the density doesn't change.

use crate::field::Field;
use crate::noise::Rng;

/// The order the rows are visited in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scan {
    /// Every row left to right: the classic look, with its "worms" in the mid-tones.
    Raster,
    /// Rows alternate direction, which breaks up long diagonal streaks.
    #[default]
    Serpentine,
}

/// A 1-bit image: each pixel is either set (the colour) or clear (transparent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    width: usize,
    height: usize,
    bits: Vec<bool>,
}

impl Mask {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            bits: vec![false; width * height],
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn get(&self, x: usize, y: usize) -> bool {
        self.bits[y * self.width + x]
    }

    pub fn set(&mut self, x: usize, y: usize, on: bool) {
        self.bits[y * self.width + x] = on;
    }

    /// How many pixels are set.
    pub fn count(&self) -> usize {
        self.bits.iter().filter(|&&b| b).count()
    }

    /// The share of pixels set, from 0 to 1.
    pub fn density(&self) -> f64 {
        if self.bits.is_empty() {
            return 0.0;
        }
        self.count() as f64 / self.bits.len() as f64
    }

    /// The share of pixels set in a rectangle (`x0..x1`, `y0..y1`).
    pub fn density_in(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> f64 {
        let mut n = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                n += usize::from(self.get(x, y));
            }
        }
        let area = (x1 - x0) * (y1 - y0);
        if area == 0 {
            0.0
        } else {
            n as f64 / area as f64
        }
    }

    /// The pixels as rows of bytes, eight to a byte, the leftmost in the high bit (as PNG
    /// stores a 1-bit image).
    pub fn packed_rows(&self) -> Vec<u8> {
        let stride = self.width.div_ceil(8);
        let mut out = vec![0u8; stride * self.height];
        for y in 0..self.height {
            for x in 0..self.width {
                if self.get(x, y) {
                    out[y * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        out
    }
}

/// How to dither.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Options {
    pub scan: Scan,
    /// How far the threshold moves either way for each pixel (0: not at all; 0.25: from ¼ to ¾).
    pub jitter: f32,
    /// Below this value the threshold moves much further (from 0.05 to 0.95, seeded): in very
    /// light areas (thin fog) the first dots scatter instead of starting along the line where
    /// the carried error first reaches ½. The error still diffuses, so the dots stay evenly
    /// spread and the density is kept. 0: off.
    pub sparse: f32,
    /// The seed for the jitter and the scattered dots.
    pub seed: u64,
}

/// Dithers a field that repeats across (its right edge continues into its left one) so the
/// mask can be repeated side by side too. The field is extended by `margin` columns on each
/// side, taken from the other end, and dithered whole; the middle is kept. Both edges of the
/// result are then in the middle of the same texture, so where the tiles meet there's no line
/// of fresh error diffusion, only more of the same grain.
pub fn dither_wrapped(field: &Field, opts: Options, margin: usize) -> Mask {
    let (w, h) = (field.width(), field.height());
    if w == 0 {
        return Mask::new(0, h);
    }
    let m = margin.min(w);
    let wide = Field::from_fn(w + 2 * m, h, |x, y| {
        let sx = ((x as usize) + w - m) % w;
        field.get(sx, y as usize)
    });
    let full = dither(&wide, opts);
    let mut out = Mask::new(w, h);
    for y in 0..h {
        for x in 0..w {
            out.set(x, y, full.get(x + m, y));
        }
    }
    out
}

/// Dithers `field` to a mask, with a fixed threshold of ½.
pub fn floyd_steinberg(field: &Field, scan: Scan) -> Mask {
    dither(
        field,
        Options {
            scan,
            ..Options::default()
        },
    )
}

/// Dithers `field` to a mask.
pub fn dither(field: &Field, opts: Options) -> Mask {
    let (scan, jitter) = (opts.scan, opts.jitter.clamp(0.0, 0.49));
    let mut rng = Rng::new(opts.seed);
    let (w, h) = (field.width(), field.height());
    let mut mask = Mask::new(w, h);
    if w == 0 || h == 0 {
        return mask;
    }
    // This row and the next, with the error carried into them.
    let mut row: Vec<f32> = field.values()[..w].to_vec();
    let mut next = vec![0.0f32; w];
    for y in 0..h {
        if y + 1 < h {
            next.copy_from_slice(&field.values()[(y + 1) * w..(y + 2) * w]);
        }
        let backwards = scan == Scan::Serpentine && y % 2 == 1;
        for i in 0..w {
            let x = if backwards { w - 1 - i } else { i };
            let old = row[x];
            let threshold = if jitter > 0.0 {
                0.5 + jitter * (2.0 * rng.next_f32() - 1.0)
            } else {
                0.5
            };
            // A pixel the field leaves empty, or makes solid, stays so, and takes the error
            // carried to it with it: a shape's outline stays where the field puts it.
            let value = field.get(x, y);
            let exact = value <= 0.0 || value >= 1.0;
            // In very light areas the threshold moves much more: the first dots don't line up.
            let threshold = if !exact && value < opts.sparse {
                0.5 + 0.45 * (2.0 * rng.next_f32() - 1.0)
            } else {
                threshold
            };
            let on = if exact {
                value >= 1.0
            } else {
                old >= threshold
            };
            mask.set(x, y, on);
            let err = if exact {
                0.0
            } else {
                old - if on { 1.0 } else { 0.0 }
            };
            // "Ahead" and "behind" follow the direction of the row.
            let ahead = if backwards {
                x.checked_sub(1)
            } else {
                Some(x + 1).filter(|&a| a < w)
            };
            let behind = if backwards {
                Some(x + 1).filter(|&b| b < w)
            } else {
                x.checked_sub(1)
            };
            if let Some(a) = ahead {
                row[a] += err * (7.0 / 16.0);
            }
            if y + 1 < h {
                if let Some(b) = behind {
                    next[b] += err * (3.0 / 16.0);
                }
                next[x] += err * (5.0 / 16.0);
                if let Some(a) = ahead {
                    next[a] += err * (1.0 / 16.0);
                }
            }
        }
        std::mem::swap(&mut row, &mut next);
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn density_follows_the_grey_level() {
        for level in [0.0, 0.02, 0.1, 0.25, 0.5, 0.75, 0.9, 0.98, 1.0] {
            for scan in [Scan::Raster, Scan::Serpentine] {
                let m = floyd_steinberg(&Field::constant(96, 96, level), scan);
                let d = m.density();
                assert!(
                    (d - f64::from(level)).abs() < 0.01,
                    "{scan:?} level {level}: density {d}"
                );
            }
        }
    }

    #[test]
    fn extremes_are_exact() {
        assert_eq!(
            floyd_steinberg(&Field::constant(30, 20, 0.0), Scan::default()).count(),
            0
        );
        assert_eq!(
            floyd_steinberg(&Field::constant(30, 20, 1.0), Scan::default()).count(),
            600
        );
    }

    #[test]
    fn density_rises_along_a_gradient() {
        let f = Field::from_fn(200, 64, |x, _| x / 200.0);
        let m = floyd_steinberg(&f, Scan::default());
        let bands: Vec<f64> = (0..10)
            .map(|i| m.density_in(i * 20, 0, i * 20 + 20, 64))
            .collect();
        for (i, pair) in bands.windows(2).enumerate() {
            assert!(pair[1] > pair[0], "band {i}: {bands:?}");
        }
        for (i, d) in bands.iter().enumerate() {
            let want = (i as f64 * 20.0 + 10.0) / 200.0;
            assert!((d - want).abs() < 0.04, "band {i}: {d} vs {want}");
        }
    }

    #[test]
    fn jitter_keeps_the_density_and_is_seeded() {
        for level in [0.01, 0.1, 0.5, 0.9] {
            let f = Field::constant(96, 96, level);
            let a = dither(
                &f,
                Options {
                    jitter: 0.3,
                    seed: 1,
                    ..Options::default()
                },
            );
            assert!(
                (a.density() - f64::from(level)).abs() < 0.01,
                "level {level}: {}",
                a.density()
            );
            assert_eq!(
                a,
                dither(
                    &f,
                    Options {
                        jitter: 0.3,
                        seed: 1,
                        ..Options::default()
                    }
                )
            );
        }
        let f = Field::constant(64, 64, 0.3);
        let a = dither(
            &f,
            Options {
                jitter: 0.3,
                seed: 1,
                ..Options::default()
            },
        );
        assert_ne!(
            a,
            dither(
                &f,
                Options {
                    jitter: 0.3,
                    seed: 2,
                    ..Options::default()
                }
            )
        );
    }

    #[test]
    fn sparse_areas_keep_the_density() {
        let f = Field::constant(200, 200, 0.03);
        let m = dither(
            &f,
            Options {
                sparse: 0.07,
                seed: 4,
                ..Options::default()
            },
        );
        assert!((m.density() - 0.03).abs() < 0.005, "{}", m.density());
        // No line where dots start: the first rows have about as many as any others.
        let first = m.density_in(0, 0, 200, 12);
        assert!(first > 0.012, "{first}");
    }

    #[test]
    fn empty_and_solid_pixels_stay_so() {
        let f = Field::from_fn(64, 64, |x, _| if x < 32.0 { 0.0 } else { 0.97 });
        let m = dither(
            &f,
            Options {
                jitter: 0.3,
                seed: 5,
                ..Options::default()
            },
        );
        assert_eq!(
            m.density_in(0, 0, 32, 64),
            0.0,
            "error carried into an empty area never sets a pixel there"
        );
    }

    #[test]
    fn wrapped_dithering_keeps_the_density_at_the_seam() {
        let f = Field::from_fn(120, 60, |x, y| 0.3 + 0.4 * ((x / 120.0 + y / 60.0) % 1.0));
        let m = dither_wrapped(
            &f,
            Options {
                jitter: 0.12,
                seed: 3,
                ..Options::default()
            },
            60,
        );
        // The columns either side of the seam (the last and the first) have the field's density.
        let left = m.density_in(0, 0, 6, 60);
        let right = m.density_in(114, 0, 120, 60);
        let want_left = (0..60).map(|y| f64::from(f.get(2, y))).sum::<f64>() / 60.0;
        let want_right = (0..60).map(|y| f64::from(f.get(117, y))).sum::<f64>() / 60.0;
        assert!((left - want_left).abs() < 0.06, "{left} vs {want_left}");
        assert!((right - want_right).abs() < 0.06, "{right} vs {want_right}");
    }

    #[test]
    fn same_field_same_mask() {
        let f = Field::from_fn(77, 41, |x, y| ((x * 0.37 + y * 0.11) % 1.0).abs());
        assert_eq!(
            floyd_steinberg(&f, Scan::Serpentine),
            floyd_steinberg(&f, Scan::Serpentine)
        );
    }

    #[test]
    fn packs_like_png() {
        let mut m = Mask::new(10, 2);
        m.set(0, 0, true);
        m.set(9, 0, true);
        m.set(7, 1, true);
        assert_eq!(
            m.packed_rows(),
            vec![0b1000_0000, 0b0100_0000, 0b0000_0001, 0]
        );
    }
}
