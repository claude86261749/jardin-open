//! A field: for each pixel, how much of one colour goes there, from 0 (none) to 1 (solid).
//!
//! The dithering turns that amount into the share of pixels set in the neighbourhood, so a
//! field is the "grey" picture an image is drawn from.

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    width: usize,
    height: usize,
    values: Vec<f32>,
}

impl Field {
    /// A field of zeros (nothing drawn).
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            values: vec![0.0; width * height],
        }
    }

    /// The same value everywhere.
    pub fn constant(width: usize, height: usize, value: f32) -> Self {
        Self {
            width,
            height,
            values: vec![value.clamp(0.0, 1.0); width * height],
        }
    }

    /// Each pixel from `f(x, y)`, sampled at the pixel's centre (`x + 0.5`, `y + 0.5`).
    /// Values are clamped to `[0, 1]`.
    pub fn from_fn(width: usize, height: usize, mut f: impl FnMut(f32, f32) -> f32) -> Self {
        let mut values = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                values.push(f(x as f32 + 0.5, y as f32 + 0.5).clamp(0.0, 1.0));
            }
        }
        Self {
            width,
            height,
            values,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn get(&self, x: usize, y: usize) -> f32 {
        self.values[y * self.width + x]
    }

    pub fn set(&mut self, x: usize, y: usize, value: f32) {
        self.values[y * self.width + x] = value.clamp(0.0, 1.0);
    }

    pub fn values(&self) -> &[f32] {
        &self.values
    }

    /// The average value: the share of pixels the dithering will set.
    pub fn mean(&self) -> f64 {
        if self.values.is_empty() {
            return 0.0;
        }
        self.values.iter().map(|&v| f64::from(v)).sum::<f64>() / self.values.len() as f64
    }

    /// Every value through `f` (and clamped again).
    pub fn map(mut self, f: impl Fn(f32) -> f32) -> Self {
        for v in &mut self.values {
            *v = f(*v).clamp(0.0, 1.0);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_at_pixel_centres_and_clamps() {
        let f = Field::from_fn(4, 2, |x, y| x + y - 1.0);
        assert_eq!(f.get(0, 0), 0.0); // 0.5 + 0.5 - 1
        assert_eq!(f.get(3, 1), 1.0); // clamped from 4
        assert!((Field::constant(3, 3, 0.25).mean() - 0.25).abs() < 1e-9);
    }
}
