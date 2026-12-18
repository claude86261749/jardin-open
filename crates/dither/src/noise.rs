//! Seeded randomness and smooth noise.
//!
//! The same seed gives the same numbers on every platform: everything here is integer
//! arithmetic or IEEE 754 basic operations (`+ - * /`, `floor`), which are exactly specified,
//! so no result depends on a platform's maths library.

/// SplitMix64: a small generator with a fixed, documented output sequence.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GOLDEN);
        mix(self.state)
    }

    /// Uniform in `[0, 1)`, with 24 bits of precision (all an `f32` holds).
    pub fn next_f32(&mut self) -> f32 {
        unit(self.next_u64())
    }

    /// Uniform in `[lo, hi)`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// SplitMix64's finaliser: every input bit affects every output bit.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The top 24 bits of `h` as a number in `[0, 1)`.
fn unit(h: u64) -> f32 {
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// The random value at an integer lattice point, in `[0, 1)`.
fn lattice(seed: u64, x: i64, y: i64) -> f32 {
    let k = (x as u64).wrapping_mul(GOLDEN) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    unit(mix(seed ^ mix(k)))
}

/// Smoothstep's curve on `[0, 1]`: flat at both ends, so the noise has no visible grid.
fn fade(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Value noise: random values on an integer grid, smoothly interpolated between.
///
/// With a period, the noise repeats every `period` units along that axis, so an image made
/// from it tiles without a seam when its size is a whole number of periods.
#[derive(Clone, Copy, Debug)]
pub struct Noise {
    seed: u64,
    period_x: Option<i64>,
    period_y: Option<i64>,
}

impl Noise {
    pub fn new(seed: u64) -> Self {
        Self {
            seed: mix(seed),
            period_x: None,
            period_y: None,
        }
    }

    /// The same noise, repeating every `px` units in x and `py` in y (`None`: never).
    pub fn periodic(self, px: Option<u32>, py: Option<u32>) -> Self {
        Self {
            period_x: px.map(i64::from),
            period_y: py.map(i64::from),
            ..self
        }
    }

    fn at(&self, seed: u64, x: i64, y: i64, scale: i64) -> f32 {
        let wrap = |v: i64, p: Option<i64>| p.map_or(v, |p| v.rem_euclid(p * scale));
        lattice(seed, wrap(x, self.period_x), wrap(y, self.period_y))
    }

    fn octave(&self, x: f32, y: f32, seed: u64, scale: i64) -> f32 {
        let (fx, fy) = (x.floor(), y.floor());
        let (ix, iy) = (fx as i64, fy as i64);
        let (tx, ty) = (fade(x - fx), fade(y - fy));
        let top = lerp(
            self.at(seed, ix, iy, scale),
            self.at(seed, ix + 1, iy, scale),
            tx,
        );
        let bottom = lerp(
            self.at(seed, ix, iy + 1, scale),
            self.at(seed, ix + 1, iy + 1, scale),
            tx,
        );
        lerp(top, bottom, ty)
    }

    /// Smooth noise in `[0, 1)`, one grid cell per unit.
    pub fn value(&self, x: f32, y: f32) -> f32 {
        self.octave(x, y, self.seed, 1)
    }

    /// Noise along a line: `value(x, 0)`.
    pub fn value1(&self, x: f32) -> f32 {
        self.value(x, 0.0)
    }

    /// Fractal noise in `[0, 1)`: `octaves` layers, each at twice the frequency and half the
    /// weight of the one before. A period applies to the first layer and so to all of them.
    pub fn fbm(&self, x: f32, y: f32, octaves: u32) -> f32 {
        let (mut sum, mut weight, mut total, mut f) = (0.0, 1.0, 0.0, 1.0);
        let mut scale = 1i64;
        for o in 0..octaves.max(1) {
            let seed = mix(self.seed ^ u64::from(o).wrapping_mul(GOLDEN));
            sum += weight * self.octave(x * f, y * f, seed, scale);
            total += weight;
            weight *= 0.5;
            f *= 2.0;
            scale *= 2;
        }
        sum / total
    }

    /// Fractal noise along a line.
    pub fn fbm1(&self, x: f32, octaves: u32) -> f32 {
        self.fbm(x, 0.0, octaves)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_ne!(Rng::new(7).next_u64(), Rng::new(8).next_u64());
    }

    #[test]
    fn noise_in_range_and_seeded() {
        let n = Noise::new(3);
        let m = Noise::new(4);
        let mut differs = false;
        for i in 0..500 {
            let (x, y) = (i as f32 * 0.37, i as f32 * 0.11);
            let v = n.fbm(x, y, 4);
            assert!((0.0..1.0).contains(&v), "{v}");
            assert_eq!(v.to_bits(), Noise::new(3).fbm(x, y, 4).to_bits());
            differs |= v != m.fbm(x, y, 4);
        }
        assert!(differs);
    }

    #[test]
    fn periodic_noise_repeats() {
        let n = Noise::new(11).periodic(Some(6), Some(4));
        for i in 0..40 {
            // Quarter steps: exact in f32, so x + 6 has the same fraction as x.
            let (x, y) = (i as f32 * 0.25, i as f32 * 0.125);
            assert_eq!(
                n.fbm(x, y, 3).to_bits(),
                n.fbm(x + 6.0, y + 4.0, 3).to_bits()
            );
        }
    }
}
