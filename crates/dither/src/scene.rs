//! Pictures made of simple shapes, one field per colour.
//!
//! A scene is painted back to front. Painting a shape sets its colour's field where the shape
//! is and clears the other colours there, so a shrub in front hides the fog behind it: once
//! dithered, each colour is a 1-bit layer, and the layers never draw over each other.

use crate::dither::{Mask, Options, dither, dither_wrapped};
use crate::field::Field;
use crate::noise::Noise;

/// The colour a layer is drawn in. The UI picks the actual colour per theme (`css_var`); the
/// PNG stores the light theme's, for viewing the file on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Ink {
    /// The darker green of jardin's art.
    Green,
    /// The slate blue of jardin's art.
    Blue,
    /// The ochre accent: a few pixels at most.
    Accent,
    /// A section band (`--green` or `--blue`), for band edges.
    Band,
    /// The page's fog, drawn over a band (wisps).
    Fog,
}

impl Ink {
    pub const ALL: [Ink; 5] = [Ink::Green, Ink::Blue, Ink::Accent, Ink::Band, Ink::Fog];

    /// The file-name suffix and CSS class part.
    pub fn name(self) -> &'static str {
        match self {
            Ink::Green => "green",
            Ink::Blue => "blue",
            Ink::Accent => "accent",
            Ink::Band => "band",
            Ink::Fog => "fog",
        }
    }

    /// The CSS variable the UI fills the layer with.
    pub fn css_var(self) -> &'static str {
        match self {
            Ink::Green => "--land-green",
            Ink::Blue => "--land-blue",
            Ink::Accent => "--land-accent",
            Ink::Band => "--green or --blue",
            Ink::Fog => "--fog",
        }
    }

    /// The light theme's colour, stored in the PNG.
    pub fn preview_rgb(self) -> [u8; 3] {
        match self {
            Ink::Green => [0x54, 0x6c, 0x50],
            Ink::Blue => [0x60, 0x80, 0x96],
            Ink::Accent => [0xc8, 0xa5, 0x48],
            Ink::Band => [0xa9, 0xb8, 0xa1],
            Ink::Fog => [0xe3, 0xe7, 0xe1],
        }
    }
}

/// A shape: where it is, and its tone (the share of pixels to set) at each point.
pub trait Shape {
    /// The box it covers: `(x0, y0, x1, y1)` in pixels.
    fn bounds(&self) -> (f32, f32, f32, f32);
    /// At `(x, y)`: how much of the pixel the shape covers, and its tone there; both 0 to 1.
    fn sample(&self, x: f32, y: f32) -> (f32, f32);
}

/// Coverage from a signed distance in pixels (negative inside): a one-pixel soft edge, so
/// outlines dither into a ragged edge instead of a stair-step.
fn edge(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

/// A light direction, normalised: `(x, y, z)` with y down and z towards the viewer.
#[derive(Clone, Copy, Debug)]
pub struct Light(f32, f32, f32);

impl Light {
    pub fn new(x: f32, y: f32, z: f32) -> Self {
        let n = (x * x + y * y + z * z).sqrt();
        Light(x / n, y / n, z / n)
    }

    /// From the upper left, as in jardin's art.
    pub fn upper_left() -> Self {
        Light::new(-0.55, -0.65, 0.55)
    }

    fn dot(self, nx: f32, ny: f32, nz: f32) -> f32 {
        (self.0 * nx + self.1 * ny + self.2 * nz).max(0.0)
    }
}

/// A shaded ball: a shrub, a round tree. Tone is `lit` where the light hits it squarely and
/// `shade` where it doesn't: the pixels are darker than the page, so more of them reads as shadow.
#[derive(Clone, Copy, Debug)]
pub struct Ball {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub lit: f32,
    pub shade: f32,
    pub light: Light,
}

impl Ball {
    pub fn new(cx: f32, cy: f32, r: f32, lit: f32, shade: f32) -> Self {
        Self {
            cx,
            cy,
            r,
            lit,
            shade,
            light: Light::upper_left(),
        }
    }
}

impl Shape for Ball {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        (
            self.cx - self.r - 1.0,
            self.cy - self.r - 1.0,
            self.cx + self.r + 1.0,
            self.cy + self.r + 1.0,
        )
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let (dx, dy) = ((x - self.cx) / self.r, (y - self.cy) / self.r);
        let q = dx * dx + dy * dy;
        let d = (q.sqrt() - 1.0) * self.r;
        let nz = (1.0 - q.min(1.0)).sqrt();
        // Solid where the light doesn't reach (the lower right), dithered lighter towards the
        // lit side, so a shrub reads as a rounded clump.
        let lit = ramp(0.15, 0.9, self.light.dot(dx, dy, nz));
        (edge(d), self.shade + (self.lit - self.shade) * lit)
    }
}

/// Smoothstep from `a` to `b` (either way round): 0 at `a`, 1 at `b`.
fn ramp(a: f32, b: f32, v: f32) -> f32 {
    let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A cypress the way jardin.dev draws them: a broad cone, its base about a third of its height,
/// its sides bulging a little, and a blunt, rounded crown, never thinner than three pixels.
/// Shaded as a volume lit from the upper left: denser on the shadow side (the right), thinning
/// towards the lit side (the left), and even where it's too narrow for a gradient. It can lean,
/// and its outline can be bumpy, as foliage is.
#[derive(Clone, Copy, Debug)]
pub struct Cypress {
    pub x: f32,
    pub foot: f32,
    pub height: f32,
    /// Half its width at the foot.
    pub half_width: f32,
    /// Tone on the lit edge, and on the shadow side.
    pub lit: f32,
    pub shade: f32,
    /// How far it leans: pixels sideways per pixel of height (+: to the right).
    pub lean: f32,
    /// How bumpy its outline is (a share of its width), and which bumps: a fixed id, so a tree
    /// keeps its outline whatever the picture's seed.
    pub bumps: f32,
    pub id: u64,
}

impl Cypress {
    pub fn new(x: f32, foot: f32, height: f32, half_width: f32, lit: f32, shade: f32) -> Self {
        Self {
            x,
            foot,
            height,
            half_width,
            lit,
            shade,
            lean: 0.0,
            bumps: 0.0,
            id: 0,
        }
    }

    /// Leaning by `lean` pixels per pixel of height.
    pub fn leaning(self, lean: f32) -> Self {
        Self { lean, ..self }
    }

    /// With an irregular outline: bumps of `amount` of its width, from bumps `id`.
    pub fn bumpy(self, amount: f32, id: u64) -> Self {
        Self {
            bumps: amount,
            id,
            ..self
        }
    }

    /// Half the width of the crown: the top is this wide, then rounds off.
    fn crown(&self) -> f32 {
        (self.half_width * 0.1).clamp(1.75, 2.5)
    }

    /// Half its width at height `t` (0 at the foot, 1 where the crown starts to round off).
    fn half_at(&self, t: f32) -> f32 {
        let top = self.crown();
        let foot = if t < 0.04 { (t / 0.04).sqrt() } else { 1.0 };
        (top + (self.half_width - top) * (1.0 - t) * (1.0 + 0.35 * t)) * foot
    }
}

impl Shape for Cypress {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let w = self.half_width * (1.0 + self.bumps) + 1.0;
        let tilt = self.lean * (self.height + 2.0);
        (
            self.x - w + tilt.min(0.0),
            self.foot - self.height - self.crown() * 0.7 - 1.0,
            self.x + w + tilt.max(0.0),
            self.foot + 1.0,
        )
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let top = self.foot - self.height;
        let crown = self.crown();
        let half = if y < top {
            // The rounded crown: a low half ellipse on the flat top, never narrower than three
            // pixels.
            let (dy, cap) = (top - y, crown * 0.7);
            if dy >= cap {
                return (0.0, 0.0);
            }
            let q = dy / cap;
            (crown * (1.0 - q * q).sqrt()).max(1.5)
        } else {
            let t = (self.foot - y) / self.height;
            if t < 0.0 {
                return (0.0, 0.0);
            }
            self.half_at(t)
        };
        let cx = self.x + self.lean * (self.foot - y);
        // Bumps: each side its own, a few along the height; never thinner than three pixels.
        let half = if self.bumps > 0.0 {
            let n = Noise::new(self.id);
            let side = if x < cx { 0.0 } else { 5.0 };
            let along = (self.foot - y) / self.height.max(1.0) * 4.0;
            (half * (1.0 + 2.0 * self.bumps * (n.fbm(along, side, 2) - 0.5))).max(1.5)
        } else {
            half
        };
        let u = ((x - cx) / half.max(0.5)).clamp(-1.0, 1.0);
        let shadow = ramp(-1.0, 0.55, u);
        let narrow = ramp(4.0, 2.0, half);
        let tone = self.lit + (self.shade - self.lit) * shadow;
        (
            edge((x - cx).abs() - half),
            tone + (self.shade - tone) * narrow,
        )
    }
}

/// A clump of foliage: a lumpy ellipse, shaded like a ball. Shrubs, round trees, and broad low
/// ones. Its lumps come from a fixed id, so its outline doesn't change with a picture's seed.
#[derive(Clone, Copy, Debug)]
pub struct Clump {
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
    /// How lumpy the outline is: a share of the radius.
    pub lumps: f32,
    pub id: u64,
    /// Tone where the light hits it squarely, and where it doesn't.
    pub lit: f32,
    pub shade: f32,
}

impl Shape for Clump {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let k = 1.0 + self.lumps + 0.1;
        (
            self.cx - self.rx * k - 1.0,
            self.cy - self.ry * k - 1.0,
            self.cx + self.rx * k + 1.0,
            self.cy + self.ry * k + 1.0,
        )
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let (dx, dy) = ((x - self.cx) / self.rx, (y - self.cy) / self.ry);
        let q = (dx * dx + dy * dy).sqrt();
        // The outline wanders with the direction from the centre: noise on a circle.
        let (nx, ny) = if q > 1e-6 {
            (dx / q, dy / q)
        } else {
            (1.0, 0.0)
        };
        let n = Noise::new(self.id);
        let reach = 1.0 + 2.0 * self.lumps * (n.fbm(nx * 1.7 + 3.0, ny * 1.7 + 3.0, 2) - 0.5);
        let d = (q - reach) * self.rx.min(self.ry);
        let (sx, sy) = (dx / reach, dy / reach);
        let r2 = (sx * sx + sy * sy).min(1.0);
        let lit = ramp(
            0.15,
            0.9,
            Light::upper_left().dot(sx, sy, (1.0 - r2).sqrt()),
        );
        (edge(d), self.shade + (self.lit - self.shade) * lit)
    }
}

/// An ellipse along a direction: a leaf, a cloud, a stone.
#[derive(Clone, Copy, Debug)]
pub struct Ellipse {
    pub cx: f32,
    pub cy: f32,
    /// Radius along `dir`, and across it.
    pub along: f32,
    pub across: f32,
    /// The direction of the long axis, as a vector (any length).
    pub dir: (f32, f32),
    /// Tone on the side the axis' left normal points to, and on the other side.
    pub tone_a: f32,
    pub tone_b: f32,
}

impl Shape for Ellipse {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let r = self.along.max(self.across) + 1.0;
        (self.cx - r, self.cy - r, self.cx + r, self.cy + r)
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let n = (self.dir.0 * self.dir.0 + self.dir.1 * self.dir.1).sqrt();
        let (ux, uy) = (self.dir.0 / n, self.dir.1 / n);
        let (px, py) = (x - self.cx, y - self.cy);
        let a = (px * ux + py * uy) / self.along;
        let b = (-px * uy + py * ux) / self.across;
        let d = ((a * a + b * b).sqrt() - 1.0) * self.across.min(self.along);
        let side = (b * 0.5 + 0.5).clamp(0.0, 1.0);
        (edge(d), self.tone_a + (self.tone_b - self.tone_a) * side)
    }
}

/// A thick line between two points with round ends: a stem, a branch.
#[derive(Clone, Copy, Debug)]
pub struct Stroke {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub radius: f32,
    pub tone: f32,
}

impl Shape for Stroke {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let r = self.radius + 1.0;
        (
            self.from.0.min(self.to.0) - r,
            self.from.1.min(self.to.1) - r,
            self.from.0.max(self.to.0) + r,
            self.from.1.max(self.to.1) + r,
        )
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let (ax, ay) = self.from;
        let (bx, by) = (self.to.0 - ax, self.to.1 - ay);
        let len2 = bx * bx + by * by;
        let t = if len2 > 0.0 {
            (((x - ax) * bx + (y - ay) * by) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (dx, dy) = (x - ax - bx * t, y - ay - by * t);
        (edge((dx * dx + dy * dy).sqrt() - self.radius), self.tone)
    }
}

/// Ground: everything below a noisy line, with a noisy tone.
#[derive(Clone, Copy, Debug)]
pub struct Ground {
    pub top: f32,
    pub roughness: f32,
    pub width: f32,
    pub height: f32,
    pub tone: f32,
    pub texture: f32,
    pub noise: Noise,
}

impl Shape for Ground {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        (
            0.0,
            self.top - self.roughness - 1.0,
            self.width,
            self.height,
        )
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let line = self.top - self.roughness * self.noise.fbm1(x / 23.0, 3);
        let tone = self.tone + self.texture * (self.noise.fbm(x / 9.0, y / 5.0, 2) - 0.5);
        (edge(line - y), tone)
    }
}

/// A shape moved sideways by `dx`: for painting a scene that repeats across, each shape is
/// painted where it is and one period to either side.
#[derive(Clone, Copy, Debug)]
pub struct Shifted<S: Shape> {
    pub shape: S,
    pub dx: f32,
}

impl<S: Shape> Shape for Shifted<S> {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let (x0, y0, x1, y1) = self.shape.bounds();
        (x0 + self.dx, y0, x1 + self.dx, y1)
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        self.shape.sample(x - self.dx, y)
    }
}

/// One field per colour, the same size.
#[derive(Clone, Debug)]
pub struct Scene {
    width: usize,
    height: usize,
    layers: Vec<(Ink, Field)>,
    /// For each pixel, the layer of the last shape that covered at least half of it: where
    /// the dithering sets two colours at an edge, that one is kept.
    top: Vec<Option<usize>>,
}

impl Scene {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            layers: Vec::new(),
            top: vec![None; width * height],
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    fn layer(&mut self, ink: Ink) -> usize {
        if let Some(i) = self.layers.iter().position(|(k, _)| *k == ink) {
            return i;
        }
        self.layers.push((ink, Field::new(self.width, self.height)));
        self.layers.len() - 1
    }

    /// Paints `shape` in `ink` over what's there, and clears the other colours under it.
    pub fn paint(&mut self, ink: Ink, shape: &dyn Shape) {
        let me = self.layer(ink);
        let (x0, y0, x1, y1) = shape.bounds();
        let clampx = |v: f32| (v.floor().max(0.0) as usize).min(self.width);
        let clampy = |v: f32| (v.floor().max(0.0) as usize).min(self.height);
        let (x0, x1, y0, y1) = (clampx(x0), clampx(x1 + 1.0), clampy(y0), clampy(y1 + 1.0));
        for y in y0..y1 {
            for x in x0..x1 {
                let (a, tone) = shape.sample(x as f32 + 0.5, y as f32 + 0.5);
                if a <= 0.0 {
                    continue;
                }
                if a >= 0.5 {
                    self.top[y * self.width + x] = Some(me);
                }
                for (i, (_, f)) in self.layers.iter_mut().enumerate() {
                    let v = f.get(x, y);
                    f.set(
                        x,
                        y,
                        if i == me {
                            v * (1.0 - a) + tone * a
                        } else {
                            v * (1.0 - a)
                        },
                    );
                }
            }
        }
    }

    /// Paints `shape` as in [`Scene::paint`], and again one scene width to the left and to the
    /// right: what sticks out of one side comes back in on the other, so the scene repeats.
    pub fn paint_wrapped<S: Shape + Copy>(&mut self, ink: Ink, shape: S) {
        let w = self.width as f32;
        for dx in [-w, 0.0, w] {
            self.paint(ink, &Shifted { shape, dx });
        }
    }

    /// Where any shape is: set wherever a painted shape covers at least half the pixel. Not
    /// dithered: the UI uses it to keep another picture's colours out from behind this one's.
    pub fn silhouette(&self) -> Mask {
        let mut m = Mask::new(self.width, self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                m.set(x, y, self.top[y * self.width + x].is_some());
            }
        }
        m
    }

    /// Multiplies every colour's field by `f(y)`, row by row: to fade a picture upward, say.
    pub fn scale_rows(&mut self, f: impl Fn(f32) -> f32) {
        let (w, h) = (self.width, self.height);
        for (_, field) in &mut self.layers {
            for y in 0..h {
                let k = f(y as f32 + 0.5);
                for x in 0..w {
                    let v = field.get(x, y);
                    field.set(x, y, v * k);
                }
            }
        }
    }

    /// Adds `f(x, y)` to `ink`'s field (a haze, scattered dots), under what's painted later.
    pub fn haze(&mut self, ink: Ink, f: impl Fn(f32, f32) -> f32) {
        let me = self.layer(ink);
        let (w, h) = (self.width, self.height);
        let field = &mut self.layers[me].1;
        for y in 0..h {
            for x in 0..w {
                let v = field.get(x, y) + f(x as f32 + 0.5, y as f32 + 0.5).max(0.0);
                field.set(x, y, v);
            }
        }
    }

    pub fn field(&self, ink: Ink) -> Option<&Field> {
        self.layers.iter().find(|(k, _)| *k == ink).map(|(_, f)| f)
    }

    /// Each colour dithered to a mask, in the order the colours were first used. No pixel is
    /// set in two masks: where the dithering sets two at a shape's edge, the shape in front
    /// keeps it (or, away from shapes, the colour with more there).
    pub fn render(&self, opts: Options) -> Vec<(Ink, Mask)> {
        self.render_with(opts, None)
    }

    /// As [`Scene::render`], for a scene that repeats across (painted with
    /// [`Scene::paint_wrapped`]): each layer is dithered with [`dither_wrapped`], so the masks
    /// repeat without a seam too.
    pub fn render_wrapped(&self, opts: Options) -> Vec<(Ink, Mask)> {
        self.render_with(opts, Some(self.width / 2))
    }

    fn render_with(&self, opts: Options, wrap: Option<usize>) -> Vec<(Ink, Mask)> {
        let mut masks: Vec<Mask> = self
            .layers
            .iter()
            .enumerate()
            .map(|(i, (_, f))| {
                let o = Options {
                    seed: opts.seed.wrapping_add(i as u64),
                    ..opts
                };
                match wrap {
                    Some(margin) => dither_wrapped(f, o, margin),
                    None => dither(f, o),
                }
            })
            .collect();
        for y in 0..self.height {
            for x in 0..self.width {
                let set: Vec<usize> = (0..masks.len()).filter(|&i| masks[i].get(x, y)).collect();
                if set.len() < 2 {
                    continue;
                }
                let front = self.top[y * self.width + x].filter(|t| set.contains(t));
                let keep = front.unwrap_or_else(|| {
                    let value = |i: usize| self.layers[i].1.get(x, y);
                    set.iter().copied().fold(
                        set[0],
                        |best, i| if value(i) > value(best) { i } else { best },
                    )
                });
                for i in set {
                    if i != keep {
                        masks[i].set(x, y, false);
                    }
                }
            }
        }
        self.layers.iter().map(|(ink, _)| *ink).zip(masks).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_shapes_hide_back_ones() {
        let mut s = Scene::new(40, 40);
        s.paint(Ink::Blue, &Ball::new(20.0, 20.0, 12.0, 0.6, 0.6));
        s.paint(Ink::Green, &Ball::new(20.0, 20.0, 6.0, 1.0, 1.0));
        let layers = s.render(Options::default());
        let (_, blue) = &layers[0];
        let (_, green) = &layers[1];
        for y in 0..40 {
            for x in 0..40 {
                assert!(!(blue.get(x, y) && green.get(x, y)), "both set at {x},{y}");
            }
        }
        assert!(green.get(20, 20) && !blue.get(20, 20));
        assert!(
            blue.density_in(8, 18, 13, 23) > 0.3,
            "the blue ring is still there"
        );
    }

    #[test]
    fn cypresses_have_blunt_crowns_and_no_needles() {
        for h in [22.0f32, 40.0, 90.0, 140.0] {
            let mut s = Scene::new(80, 160);
            s.paint(
                Ink::Green,
                &Cypress::new(40.0, 150.0, h, h / 6.0, 0.32, 1.0),
            );
            let shape = s.silhouette();
            let rows: Vec<usize> = (0..160)
                .map(|y| (0..80).filter(|&x| shape.get(x, y)).count())
                .filter(|&n| n > 0)
                .collect();
            assert!(
                rows.iter().all(|&n| n >= 3),
                "h {h}: a row thinner than 3 px: {rows:?}"
            );
            let base = *rows.iter().max().unwrap() as f32;
            assert!(
                base >= h / 3.0 - 2.0,
                "h {h}: base {base} is about a third of the height"
            );
            // Dithered, the crown's top rows are still solid enough to read as a blunt top.
            let (_, m) = &s.render(Options::default())[0];
            let first = (0..160).find(|&y| (0..80).any(|x| m.get(x, y))).unwrap();
            let top: usize = (first..first + 3)
                .map(|y| (0..80).filter(|&x| m.get(x, y)).count())
                .sum();
            assert!(top >= 6, "h {h}: the top three rows have {top} pixels");
        }
    }

    #[test]
    fn leaning_bumpy_cypresses_keep_their_crown() {
        let mut s = Scene::new(120, 160);
        s.paint(
            Ink::Green,
            &Cypress::new(50.0, 150.0, 100.0, 16.0, 0.32, 1.0)
                .leaning(0.1)
                .bumpy(0.15, 7),
        );
        let shape = s.silhouette();
        let rows: Vec<(usize, usize)> = (0..160)
            .filter_map(|y| {
                let xs: Vec<usize> = (0..120).filter(|&x| shape.get(x, y)).collect();
                xs.first().map(|&a| (a, xs.len()))
            })
            .collect();
        assert!(rows.iter().all(|&(_, n)| n >= 3), "never thinner than 3 px");
        let (top_x, _) = rows[0];
        assert!(top_x > 50 + 5, "the crown leans right: {top_x}");
    }

    #[test]
    fn clumps_are_lumpy_but_whole() {
        let mut s = Scene::new(60, 60);
        let c = Clump {
            cx: 30.0,
            cy: 30.0,
            rx: 20.0,
            ry: 14.0,
            lumps: 0.12,
            id: 3,
            lit: 0.2,
            shade: 1.0,
        };
        s.paint(Ink::Green, &c);
        let m = s.silhouette();
        assert!(m.get(30, 30) && !m.get(2, 2));
        let rows = (0..60).filter(|&y| (0..60).any(|x| m.get(x, y))).count();
        assert!((22..36).contains(&rows), "about its height: {rows}");
        let (_, d) = &s.render(Options::default())[0];
        assert!(
            d.density_in(34, 34, 44, 40) > d.density_in(16, 20, 26, 26),
            "denser in shadow"
        );
    }

    #[test]
    fn cypresses_are_solid_on_the_shadow_side() {
        let mut s = Scene::new(80, 160);
        s.paint(
            Ink::Green,
            &Cypress::new(40.0, 150.0, 120.0, 20.0, 0.32, 1.0),
        );
        let (_, m) = &s.render(Options::default())[0];
        assert!(m.density_in(44, 90, 52, 140) > 0.95, "the right is solid");
        assert!(m.density_in(24, 110, 32, 140) < 0.6, "the left is lighter");
    }

    #[test]
    fn balls_are_denser_in_shadow() {
        let mut s = Scene::new(64, 64);
        s.paint(Ink::Green, &Ball::new(32.0, 32.0, 28.0, 0.15, 0.95));
        let (_, m) = &s.render(Options::default())[0];
        assert!(m.density_in(10, 10, 26, 26) < m.density_in(38, 38, 54, 54));
    }
}
