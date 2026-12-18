//! The UI's art: what each picture is made of, its size and its seed.
//!
//! Everything is drawn small, dithered to 1 bit per colour, and shown scaled up by a whole
//! number (2× or 3×) with `image-rendering: pixelated`, so every pixel is the same size.

use crate::dither::{Mask, Options, Scan};
use crate::field::Field;
use crate::noise::{Noise, Rng};
use crate::pngio;
use crate::scene::{Ball, Cypress, Ellipse, Ground, Ink, Scene, Stroke};

/// Which side of a band an edge texture is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// The band starts below: nothing at the top, solid band at the bottom.
    Top,
    /// The band ends above: solid band at the top, nothing at the bottom.
    Bottom,
}

/// A band's edge: solid on the band's side, empty on the other, and between them a gradient
/// whose line wanders, as on jardin.dev's section bands. It tiles across: the noise repeats
/// over the width, so the texture can be repeated side by side without a seam.
pub fn band_edge(width: usize, height: usize, seed: u64, edge: Edge) -> Field {
    const WAVES: u32 = 5;
    const GRAIN: u32 = 60;
    let line = Noise::new(seed).periodic(Some(WAVES), None);
    let reach = Noise::new(seed ^ 0xA5).periodic(Some(WAVES), None);
    let grain = Noise::new(seed ^ 0x5A).periodic(Some(GRAIN), None);
    let (w, h) = (width as f32, height as f32);
    Field::from_fn(width, height, |x, y| {
        let u = match edge {
            Edge::Top => y / h,
            Edge::Bottom => 1.0 - y / h,
        };
        let wx = x / w * WAVES as f32;
        let start = 0.04 + 0.28 * line.fbm1(wx, 3);
        let end = start + 0.5 + 0.2 * reach.fbm1(wx, 2);
        let t = ((u - start) / (end - start)).clamp(0.0, 1.0);
        let clumps = 0.18 * (grain.fbm(x / w * GRAIN as f32, y / 6.0, 2) - 0.5);
        if t <= 0.0 || t >= 1.0 {
            t
        } else {
            t + clumps * (1.0 - (2.0 * t - 1.0).abs())
        }
    })
}

/// Sparse wisps of fog to lay over a band: about `share` of the pixels, in long soft streaks
/// spread over wide patches (the streaks bend with a second noise). It tiles both ways.
pub fn wisps(size: usize, seed: u64, share: f32) -> Field {
    const ACROSS: u32 = 3;
    const DOWN: u32 = 8;
    const WARP: u32 = 2;
    let n = Noise::new(seed).periodic(Some(ACROSS), Some(DOWN));
    let bend = Noise::new(seed ^ 0x77).periodic(Some(WARP), Some(WARP));
    let s = size as f32;
    let raw = Field::from_fn(size, size, |x, y| {
        let (u, v) = (x / s, y / s);
        let shift = bend.fbm(u * WARP as f32, v * WARP as f32, 2) - 0.5;
        let v = (v + 0.35 * shift).rem_euclid(1.0);
        (n.fbm(u * ACROSS as f32, v * DOWN as f32, 4) - 0.5).max(0.0)
    });
    let mean = raw.mean() as f32;
    let k = if mean > 0.0 { share / mean } else { 0.0 };
    raw.map(|v| v * k)
}

/// Smoothstep from `a` to `b`: 0 before `a`, 1 after `b`.
fn ramp(a: f32, b: f32, v: f32) -> f32 {
    let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fog in the sky: sparse dots, thicker low down, fading out towards the top and the sides,
/// so a picture has no visible frame.
fn sky(s: &mut Scene, seed: u64, amount: f32, cell: f32) {
    let (w, h) = (s.width() as f32, s.height() as f32);
    let n = Noise::new(seed ^ 0x51);
    s.haze(Ink::Blue, |x, y| {
        let low = ramp(0.02 * h, 0.85 * h, y);
        let sides = ramp(0.0, 0.14 * w, x) * ramp(0.0, 0.14 * w, w - x);
        amount * low * sides * (0.35 + n.fbm(x / cell, y / (cell * 0.6), 3))
    });
}

/// The ground: a low mound across the picture, thinning out at both ends.
fn ground(s: &mut Scene, seed: u64, top: f32, tone: f32) {
    let (w, h) = (s.width() as f32, s.height() as f32);
    let shape = Ground {
        top,
        roughness: 2.0,
        width: w,
        height: h,
        tone,
        texture: 0.4,
        noise: Noise::new(seed ^ 0x6),
    };
    s.paint(
        Ink::Green,
        &Sloped {
            ground: shape,
            drop: h - top,
        },
    );
}

/// A ground whose line falls away towards both ends.
#[derive(Clone, Copy, Debug)]
struct Sloped {
    ground: Ground,
    drop: f32,
}

impl crate::scene::Shape for Sloped {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        self.ground.bounds()
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let u = 2.0 * x / self.ground.width - 1.0;
        let u4 = u * u * u * u;
        self.ground.sample(x, y - self.drop * u4 * u4)
    }
}

/// The garden in fog: cypresses and round shrubs in front, fainter trees behind, a haze of fog
/// in the sky and a small sun. In the spirit of jardin.dev's hero.
pub fn garden(width: usize, height: usize, seed: u64) -> Scene {
    let (w, h) = (width as f32, height as f32);
    let mut rng = Rng::new(seed);
    let mut s = Scene::new(width, height);
    sky(&mut s, seed, 0.09, 24.0);
    s.paint(Ink::Accent, &Ball::new(w * 0.84, h * 0.2, 5.5, 0.25, 0.8));
    // Behind: faint cypresses and round trees, in fog.
    for i in 0..10 {
        let x = w * (0.08 + 0.093 * i as f32) + rng.range(-7.0, 7.0);
        if rng.next_f32() < 0.55 {
            let tall = h * rng.range(0.34, 0.62);
            s.paint(
                Ink::Blue,
                &Cypress::new(x, h * 0.86, tall, tall * rng.range(0.1, 0.14), 0.1, 0.5),
            );
        } else {
            let r = rng.range(9.0, 15.0);
            s.paint(Ink::Blue, &Ball::new(x, h * 0.84 - r * 0.6, r, 0.08, 0.46));
        }
    }
    // In front: three cypresses, shrubs, and the ground.
    for (i, at) in [0.17f32, 0.53, 0.8].into_iter().enumerate() {
        let x = w * at + rng.range(-8.0, 8.0);
        let tall = h * if i == 1 { 0.84 } else { rng.range(0.52, 0.68) };
        s.paint(
            Ink::Green,
            &Cypress::new(x, h * 0.93, tall, tall * rng.range(0.11, 0.13), 0.3, 0.96),
        );
    }
    for at in [0.08f32, 0.3, 0.42, 0.67, 0.9] {
        let cx = w * at + rng.range(-6.0, 6.0);
        let n = 2 + (rng.next_u64() % 3) as usize;
        for k in 0..n {
            let r = rng.range(8.0, 16.0) * if k == 0 { 1.0 } else { 0.72 };
            let x = cx + rng.range(-15.0, 15.0);
            let y = h * 0.92 - r * rng.range(0.45, 0.8);
            s.paint(Ink::Green, &Ball::new(x, y, r, 0.16, 0.96));
            if rng.next_f32() < 0.25 {
                s.paint(
                    Ink::Accent,
                    &Ball::new(x - r * 0.35, y - r * 0.25, 1.4, 1.0, 1.0),
                );
            }
        }
    }
    ground(&mut s, seed, h * 0.92, 0.72);
    s
}

/// No chats yet: a sprout on a mound, with the sun up.
pub fn sprout(width: usize, height: usize, seed: u64) -> Scene {
    let (w, h) = (width as f32, height as f32);
    let mut s = Scene::new(width, height);
    sky(&mut s, seed, 0.08, 12.0);
    s.paint(Ink::Accent, &Ball::new(w * 0.76, h * 0.24, 5.0, 0.3, 0.85));
    s.paint(
        Ink::Blue,
        &Ellipse {
            cx: w * 0.5,
            cy: h * 0.99,
            along: w * 0.34,
            across: h * 0.22,
            dir: (1.0, 0.0),
            tone_a: 0.3,
            tone_b: 0.75,
        },
    );
    let foot = (w * 0.5, h * 0.84);
    s.paint(
        Ink::Green,
        &Stroke {
            from: foot,
            to: (w * 0.5, h * 0.42),
            radius: 1.3,
            tone: 0.95,
        },
    );
    s.paint(
        Ink::Green,
        &Ellipse {
            cx: w * 0.4,
            cy: h * 0.42,
            along: 9.5,
            across: 4.2,
            dir: (1.0, 0.55),
            tone_a: 0.35,
            tone_b: 0.95,
        },
    );
    s.paint(
        Ink::Green,
        &Ellipse {
            cx: w * 0.6,
            cy: h * 0.36,
            along: 10.5,
            across: 4.6,
            dir: (1.0, -0.6),
            tone_a: 0.35,
            tone_b: 0.95,
        },
    );
    s
}

/// No code sessions yet: saplings in a row, waiting to grow.
pub fn saplings(width: usize, height: usize, seed: u64) -> Scene {
    let (w, h) = (width as f32, height as f32);
    let mut rng = Rng::new(seed);
    let mut s = Scene::new(width, height);
    sky(&mut s, seed, 0.08, 12.0);
    s.paint(Ink::Accent, &Ball::new(w * 0.82, h * 0.22, 4.0, 0.3, 0.85));
    s.paint(Ink::Blue, &Ball::new(w * 0.74, h * 0.66, 12.0, 0.1, 0.5));
    s.paint(
        Ink::Blue,
        &Cypress::new(w * 0.22, h * 0.86, h * 0.6, h * 0.08, 0.1, 0.5),
    );
    for (i, at) in [0.36f32, 0.5, 0.64].into_iter().enumerate() {
        let tall = h * (0.28 + 0.15 * i as f32);
        s.paint(
            Ink::Green,
            &Cypress::new(
                w * at + rng.range(-1.5, 1.5),
                h * 0.86,
                tall,
                tall * 0.16,
                0.3,
                0.96,
            ),
        );
    }
    ground(&mut s, seed, h * 0.86, 0.7);
    s
}

/// No pull requests: two branches growing into one stem, a fruit at each tip.
pub fn branches(width: usize, height: usize, seed: u64) -> Scene {
    let (w, h) = (width as f32, height as f32);
    let mut s = Scene::new(width, height);
    sky(&mut s, seed, 0.08, 12.0);
    let join = (w * 0.5, h * 0.56);
    let (left, right) = ((w * 0.32, h * 0.26), (w * 0.68, h * 0.22));
    for (a, b) in [(left, join), (right, join), (join, (w * 0.5, h * 0.9))] {
        s.paint(
            Ink::Green,
            &Stroke {
                from: a,
                to: b,
                radius: 1.6,
                tone: 0.95,
            },
        );
    }
    s.paint(Ink::Green, &Ball::new(left.0, left.1, 7.0, 0.2, 0.95));
    s.paint(Ink::Blue, &Ball::new(right.0, right.1, 7.0, 0.2, 0.95));
    s.paint(Ink::Accent, &Ball::new(join.0, join.1, 2.6, 0.6, 1.0));
    ground(&mut s, seed, h * 0.88, 0.7);
    s
}

/// What an asset is made from.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    /// One field in one colour: the file is `<name>.png`.
    Field(Ink, fn(usize, usize, u64) -> Field),
    /// A scene: one file per colour, `<name>-<colour>.png`.
    Scene(fn(usize, usize, u64) -> Scene),
}

/// One picture of the UI.
#[derive(Clone, Copy, Debug)]
pub struct Asset {
    pub name: &'static str,
    pub what: &'static str,
    pub where_used: &'static str,
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    /// The whole-number factor the UI shows it at.
    pub scale: u32,
    pub source: Source,
}

impl Asset {
    /// Each colour's mask, with its file name.
    pub fn layers(&self) -> Vec<(String, Ink, Mask)> {
        match self.source {
            Source::Field(ink, f) => {
                let mask = crate::dither::dither(
                    &f(self.width, self.height, self.seed),
                    dither_options(self.seed),
                );
                vec![(format!("{}.png", self.name), ink, mask)]
            }
            Source::Scene(f) => f(self.width, self.height, self.seed)
                .render(dither_options(self.seed))
                .into_iter()
                .map(|(ink, mask)| (format!("{}-{}.png", self.name, ink.name()), ink, mask))
                .collect(),
        }
    }

    /// The PNG files: (file name, bytes).
    pub fn files(&self) -> Result<Vec<(String, Vec<u8>)>, png::EncodingError> {
        self.layers()
            .into_iter()
            .map(|(name, ink, mask)| Ok((name, pngio::encode(&mask, ink.preview_rgb())?)))
            .collect()
    }
}

/// How the UI's art is dithered: serpentine, with a little seeded jitter so the sparse areas
/// don't start along a line.
pub fn dither_options(seed: u64) -> Options {
    Options {
        scan: Scan::Serpentine,
        jitter: 0.12,
        seed,
    }
}

fn band_top(w: usize, h: usize, seed: u64) -> Field {
    band_edge(w, h, seed, Edge::Top)
}

fn band_bottom(w: usize, h: usize, seed: u64) -> Field {
    band_edge(w, h, seed, Edge::Bottom)
}

fn fog_wisps(w: usize, _h: usize, seed: u64) -> Field {
    wisps(w, seed, 0.02)
}

/// Every picture the UI uses. Changing a seed or a size changes the files: regenerate them
/// (`jardin-dither generate ui/art`).
pub fn catalogue() -> Vec<Asset> {
    vec![
        Asset {
            name: "band-top",
            what: "a band's top edge: empty above, solid below",
            where_used: "the foot of the sign-in page and of the empty settings column (sage band)",
            width: 480,
            height: 64,
            seed: 1,
            scale: 2,
            source: Source::Field(Ink::Band, band_top),
        },
        Asset {
            name: "band-bottom",
            what: "a band's bottom edge: solid above, empty below",
            where_used: "the head of the sign-in page (slate band)",
            width: 480,
            height: 64,
            seed: 2,
            scale: 2,
            source: Source::Field(Ink::Band, band_bottom),
        },
        Asset {
            name: "wisps",
            what: "sparse fog over a band, 2% of the pixels; tiles both ways",
            where_used: "over the sage bands",
            width: 480,
            height: 480,
            seed: 3,
            scale: 2,
            source: Source::Field(Ink::Fog, fog_wisps),
        },
        Asset {
            name: "garden",
            what: "cypresses and shrubs in fog, a small sun",
            where_used: "a new chat, the sign-in page",
            width: 280,
            height: 100,
            seed: 4,
            scale: 2,
            source: Source::Scene(garden),
        },
        Asset {
            name: "sprout",
            what: "a sprout on a mound",
            where_used: "no chats yet (the sidebar)",
            width: 96,
            height: 56,
            seed: 5,
            scale: 2,
            source: Source::Scene(sprout),
        },
        Asset {
            name: "saplings",
            what: "saplings in a row",
            where_used: "no code sessions yet",
            width: 96,
            height: 56,
            seed: 6,
            scale: 2,
            source: Source::Scene(saplings),
        },
        Asset {
            name: "branches",
            what: "two branches growing into one",
            where_used: "no pull requests",
            width: 96,
            height: 56,
            seed: 7,
            scale: 2,
            source: Source::Scene(branches),
        },
    ]
}

/// The README written next to the files: what each is and how it's shown.
pub fn readme(assets: &[Asset]) -> String {
    let mut out = String::from(
        "The UI's art, generated by crates/dither (jardin-dither generate ui/art). Don't edit these by hand:\n\
         change crates/dither/src/art.rs and generate again; `jardin-dither check ui/art` says if they're stale.\n\n\
         Each PNG is 1 bit per pixel: one colour or fully transparent, tone only from how many pixels are set\n\
         (Floyd-Steinberg error diffusion). The UI uses them as CSS mask-image over a background-color, so one\n\
         file serves the light and the dark theme, and scales them by a whole number with image-rendering: pixelated.\n\n",
    );
    for a in assets {
        let inks: Vec<String> = a
            .layers()
            .iter()
            .map(|(file, ink, _)| format!("{file} ({})", ink.css_var()))
            .collect();
        out.push_str(&format!(
            "{} ({}x{} px, seed {}, shown at {}x): {}. Where: {}.\n    {}\n",
            a.name,
            a.width,
            a.height,
            a.seed,
            a.scale,
            a.what,
            a.where_used,
            inks.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_edges_go_from_empty_to_solid() {
        let top =
            crate::dither::floyd_steinberg(&band_edge(480, 64, 1, Edge::Top), Scan::default());
        assert!(top.density_in(0, 0, 480, 2) < 0.01, "empty at the top");
        assert!(top.density_in(0, 62, 480, 64) > 0.99, "solid at the bottom");
        let rows: Vec<f64> = (0..8)
            .map(|i| top.density_in(0, i * 8, 480, i * 8 + 8))
            .collect();
        assert!(rows.windows(2).all(|p| p[1] >= p[0]), "{rows:?}");
        let bottom =
            crate::dither::floyd_steinberg(&band_edge(480, 64, 1, Edge::Bottom), Scan::default());
        assert!(bottom.density_in(0, 0, 480, 2) > 0.99 && bottom.density_in(0, 62, 480, 64) < 0.01);
    }

    #[test]
    fn band_edges_tile_across() {
        let f = band_edge(480, 64, 9, Edge::Top);
        for y in 0..64 {
            let (a, b) = (f.get(0, y), f.get(479, y));
            assert!((a - b).abs() < 0.1, "row {y}: {a} vs {b}");
        }
    }

    #[test]
    fn wisps_are_sparse() {
        let d = crate::dither::floyd_steinberg(&wisps(480, 3, 0.02), Scan::default()).density();
        assert!((0.012..0.028).contains(&d), "{d}");
    }

    #[test]
    fn every_asset_is_deterministic_and_one_bit() {
        for a in catalogue() {
            let first = a.files().unwrap();
            assert_eq!(first, a.files().unwrap(), "{} changes between runs", a.name);
            assert!(!first.is_empty());
            for (name, bytes) in &first {
                let (w, h, alpha) = pngio::decode_alpha(bytes).unwrap();
                assert_eq!((w, h), (a.width, a.height), "{name}");
                assert!(
                    alpha.iter().all(|&v| v == 0 || v == 255),
                    "{name} has partial alpha"
                );
                assert!(alpha.contains(&255), "{name} is empty");
            }
        }
    }

    #[test]
    fn the_seed_matters() {
        let a = garden(160, 60, 1).render(dither_options(1));
        let b = garden(160, 60, 2).render(dither_options(1));
        assert_ne!(a, b);
    }

    #[test]
    fn scene_layers_never_overlap() {
        for a in catalogue() {
            let layers = a.layers();
            for y in 0..a.height {
                for x in 0..a.width {
                    let n = layers.iter().filter(|(_, _, m)| m.get(x, y)).count();
                    assert!(n <= 1, "{}: {n} layers at {x},{y}", a.name);
                }
            }
        }
    }
}
