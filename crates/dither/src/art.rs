//! Jardin's art: what each picture is made of, its size and its seed.
//!
//! Everything is drawn small, dithered to 1 bit per colour, and shown scaled up by a whole
//! number (2× or 3×) with `image-rendering: pixelated`, so every pixel is the same size.

use crate::dither::{Mask, Options, Scan};
use crate::field::Field;
use crate::noise::Noise;
use crate::pngio;
use crate::scene::{Ball, Cypress, Ink, Scene};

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

/// The landscape's height, in pixels before the UI's 2× scale.
pub const LAND_HEIGHT: usize = 160;
/// Where the ground starts, from the top of the landscape.
const GROUND: f32 = 148.0;

/// Smoothstep from `a` to `b`: 0 before `a`, 1 after `b`.
fn ramp(a: f32, b: f32, v: f32) -> f32 {
    let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fog: sparse dots, thickest just over the ground and thinning upward until they dissolve
/// into the page. `reach` is how high it goes above the ground (pixels, at each x), `amount`
/// the share of pixels just over the ground, `weight` a factor per x (1: all of it).
fn fog(
    s: &mut Scene,
    grain: Noise,
    cell: (f32, f32),
    amount: f32,
    reach: impl Fn(f32) -> f32,
    weight: impl Fn(f32) -> f32,
) {
    s.haze(Ink::Blue, |x, y| {
        if y >= GROUND {
            return 0.0;
        }
        let u = (GROUND - y) / reach(x);
        if u >= 1.0 {
            return 0.0;
        }
        let thin = (1.0 - u) * (1.0 - u);
        amount * weight(x) * thin * (0.35 + 1.3 * grain.fbm(x / cell.0, y / cell.1, 3))
    });
}

/// A distant tree in the fog (blue, faint) or a near one (green, dense), standing on the ground.
fn cypress(x: f32, height: f32, near: bool) -> Cypress {
    let (lit, shade) = if near { (0.4, 0.96) } else { (0.08, 0.44) };
    Cypress::new(x, GROUND, height, height * 0.115, lit, shade)
}

/// A round shrub resting on the ground (green), or a round tree in the fog (blue).
fn shrub(x: f32, r: f32, near: bool) -> Ball {
    let (lit, shade) = if near { (0.16, 0.96) } else { (0.08, 0.42) };
    Ball::new(x, GROUND - r * 0.55, r, lit, shade)
}

/// Ground whose line and grain repeat every `period` pixels.
#[derive(Clone, Copy, Debug)]
struct TiledGround {
    period: f32,
    line: Noise,
    grain: Noise,
}

const GROUND_LINE_CELLS: u32 = 14;
const GROUND_GRAIN_CELLS: u32 = 70;

impl TiledGround {
    fn new(period: usize, seed: u64) -> Self {
        Self {
            period: period as f32,
            line: Noise::new(seed ^ 0x61).periodic(Some(GROUND_LINE_CELLS), None),
            grain: Noise::new(seed ^ 0x62).periodic(Some(GROUND_GRAIN_CELLS), None),
        }
    }
}

impl crate::scene::Shape for TiledGround {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        (0.0, GROUND - 3.0, self.period, LAND_HEIGHT as f32)
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let u = x / self.period;
        let line = GROUND - 1.6 * self.line.fbm1(u * GROUND_LINE_CELLS as f32, 3);
        let tone = 0.72 + 0.4 * (self.grain.fbm(u * GROUND_GRAIN_CELLS as f32, y / 4.0, 2) - 0.5);
        ((y - line + 0.5).clamp(0.0, 1.0), tone)
    }
}

// The landscape is laid out by hand: every tree and shrub has its place and size here. The seed
// only moves the grain of the fog and of the dithering, never a tree.
//
// It comes in three parts, all on the same ground line and the same fog:
// - the middle, which repeats across any width: the ground, low fog, low shrubs and a few short
//   trees, calm behind the conversation;
// - the left and right ends, fixed to the window's edges: tall cypresses in groups with shrubs
//   at their feet, where the side columns are. The UI uses each end's silhouette to take the
//   middle's colours out from behind it.

/// Distant trees of the middle (blue): x and height.
const MID_FAR: [(f32, f32); 6] = [
    (64.0, 30.0),
    (78.0, 22.0),
    (244.0, 26.0),
    (402.0, 34.0),
    (417.0, 25.0),
    (526.0, 20.0),
];
/// Distant round trees of the middle (blue): x and radius.
const MID_FAR_ROUND: [(f32, f32); 2] = [(160.0, 9.0), (336.0, 8.0)];
/// Near trees of the middle, in pairs (green).
const MID_NEAR: [(f32, f32); 4] = [(206.0, 38.0), (219.0, 28.0), (468.0, 42.0), (481.0, 31.0)];
/// Shrubs of the middle, in four clusters (green).
const MID_SHRUBS: [(f32, f32); 10] = [
    (112.0, 7.0),
    (122.0, 9.0),
    (133.0, 6.0),
    (288.0, 5.0),
    (298.0, 8.0),
    (309.0, 6.0),
    (452.0, 6.0),
    (462.0, 8.0),
    (544.0, 7.0),
    (553.0, 5.0),
];

/// The middle of the landscape, `width` wide, repeating across.
pub fn land_middle(width: usize, height: usize, seed: u64) -> Scene {
    let w = width as f32;
    let mut s = Scene::new(width, height);
    const LINE_CELLS: u32 = 14;
    let line = Noise::new(seed ^ 0x71).periodic(Some(LINE_CELLS), None);
    let grain = Noise::new(seed ^ 0x72).periodic(Some((width / 20) as u32), None);
    fog(
        &mut s,
        grain,
        (20.0, 12.0),
        0.13,
        |x| 60.0 * (0.8 + 0.4 * line.fbm1(x / w * LINE_CELLS as f32, 2)),
        |_| 1.0,
    );
    for (x, h) in MID_FAR {
        s.paint_wrapped(Ink::Blue, cypress(x, h, false));
    }
    for (x, r) in MID_FAR_ROUND {
        s.paint_wrapped(Ink::Blue, shrub(x, r, false));
    }
    for (x, h) in MID_NEAR {
        s.paint_wrapped(Ink::Green, cypress(x, h, true));
    }
    for (x, r) in MID_SHRUBS {
        s.paint_wrapped(Ink::Green, shrub(x, r, true));
    }
    s.paint(Ink::Green, &TiledGround::new(width, seed));
    s
}

/// One end of the landscape: what stands where (x measured from the window's edge inwards).
struct End {
    far: &'static [(f32, f32)],
    far_round: &'static [(f32, f32)],
    near: &'static [(f32, f32)],
    shrubs: &'static [(f32, f32)],
    sun: Option<(f32, f32, f32)>,
    /// How high its fog rises above the ground: at the window's edge, and where it ends inwards.
    fog_reach: (f32, f32),
}

// The left end is taller: the sidebar's foot (a card) hides its lower part.
const LEFT_END: End = End {
    far: &[(70.0, 84.0), (150.0, 70.0), (200.0, 50.0)],
    far_round: &[(88.0, 14.0)],
    // A group of three by the edge, a pair, and one short tree towards the middle.
    near: &[
        (18.0, 140.0),
        (34.0, 116.0),
        (50.0, 92.0),
        (108.0, 126.0),
        (124.0, 100.0),
        (184.0, 62.0),
    ],
    shrubs: &[
        (8.0, 9.0),
        (26.0, 14.0),
        (46.0, 11.0),
        (62.0, 7.0),
        (96.0, 12.0),
        (118.0, 10.0),
        (136.0, 7.0),
        (176.0, 8.0),
        (192.0, 6.0),
    ],
    sun: None,
    fog_reach: (130.0, 64.0),
};

const RIGHT_END: End = End {
    far: &[(26.0, 74.0), (140.0, 64.0), (184.0, 50.0)],
    far_round: &[(162.0, 11.0)],
    // A group of four by the edge, and one on its own.
    near: &[
        (18.0, 74.0),
        (34.0, 94.0),
        (50.0, 118.0),
        (66.0, 102.0),
        (114.0, 86.0),
    ],
    shrubs: &[
        (6.0, 8.0),
        (24.0, 11.0),
        (48.0, 15.0),
        (74.0, 12.0),
        (108.0, 8.0),
        (126.0, 10.0),
        (162.0, 5.0),
        (174.0, 7.0),
    ],
    sun: Some((90.0, 40.0, 6.0)),
    fog_reach: (104.0, 64.0),
};

/// Paints one end. `mirror`: the edge is on the right (x counts from the right).
fn land_end(width: usize, height: usize, seed: u64, end: &End, mirror: bool) -> Scene {
    let w = width as f32;
    let at = |x: f32| if mirror { w - x } else { x };
    let mut s = Scene::new(width, height);
    let grain = Noise::new(seed ^ 0x81);
    // Fog that rises higher near the edge, and fades out towards the middle.
    let from_edge = |x: f32| if mirror { w - x } else { x };
    let (edge_reach, inner_reach) = end.fog_reach;
    let reach = |x: f32| edge_reach + (inner_reach - edge_reach) * ramp(0.0, w, from_edge(x));
    fog(&mut s, grain, (20.0, 12.0), 0.11, reach, |x| {
        let from_edge = if mirror { w - x } else { x };
        1.0 - ramp(0.45 * w, 0.92 * w, from_edge)
    });
    if let Some((x, y, r)) = end.sun {
        s.paint(Ink::Accent, &Ball::new(at(x), y, r, 0.3, 0.85));
    }
    for &(x, h) in end.far {
        s.paint(Ink::Blue, &cypress(at(x), h, false));
    }
    for &(x, r) in end.far_round {
        s.paint(Ink::Blue, &shrub(at(x), r, false));
    }
    for &(x, h) in end.near {
        s.paint(Ink::Green, &cypress(at(x), h, true));
    }
    for &(x, r) in end.shrubs {
        s.paint(Ink::Green, &shrub(at(x), r, true));
    }
    s
}

/// The left end of the landscape (under the sidebar).
pub fn land_left(width: usize, height: usize, seed: u64) -> Scene {
    land_end(width, height, seed, &LEFT_END, false)
}

/// The right end of the landscape (under the settings column).
pub fn land_right(width: usize, height: usize, seed: u64) -> Scene {
    land_end(width, height, seed, &RIGHT_END, true)
}

/// What an asset is made from.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    /// One field in one colour: the file is `<name>.png`.
    Field(Ink, fn(usize, usize, u64) -> Field),
    /// A scene: one file per colour, `<name>-<colour>.png`. `wrap`: it repeats across, and is
    /// dithered so. `silhouette`: also `<name>-shape.png`, where its shapes are.
    Scene {
        build: fn(usize, usize, u64) -> Scene,
        wrap: bool,
        silhouette: bool,
    },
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

/// The colour a silhouette file is stored in (it's only ever a mask).
const SHAPE_RGB: [u8; 3] = [0x25, 0x30, 0x2b];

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
            Source::Scene { build, wrap, .. } => {
                let scene = build(self.width, self.height, self.seed);
                let opts = dither_options(self.seed);
                let layers = if wrap {
                    scene.render_wrapped(opts)
                } else {
                    scene.render(opts)
                };
                layers
                    .into_iter()
                    .map(|(ink, mask)| (format!("{}-{}.png", self.name, ink.name()), ink, mask))
                    .collect()
            }
        }
    }

    /// The silhouette, for a scene that has one: (file name, mask).
    pub fn silhouette(&self) -> Option<(String, Mask)> {
        match self.source {
            Source::Scene {
                build,
                silhouette: true,
                ..
            } => Some((
                format!("{}-shape.png", self.name),
                build(self.width, self.height, self.seed).silhouette(),
            )),
            _ => None,
        }
    }

    /// The PNG files: (file name, bytes).
    pub fn files(&self) -> Result<Vec<(String, Vec<u8>)>, png::EncodingError> {
        let mut out = Vec::new();
        for (name, ink, mask) in self.layers() {
            out.push((name, pngio::encode(&mask, ink.preview_rgb())?));
        }
        if let Some((name, mask)) = self.silhouette() {
            out.push((name, pngio::encode(&mask, SHAPE_RGB)?));
        }
        Ok(out)
    }
}

/// How the UI's art is dithered: serpentine, with a little seeded jitter so the sparse areas
/// don't start along a line.
pub fn dither_options(seed: u64) -> Options {
    Options {
        scan: Scan::Serpentine,
        jitter: 0.12,
        sparse: 0.07,
        seed,
    }
}

/// Every picture the UI uses. Changing a seed or a size changes the files: regenerate them
/// (`jardin-dither generate ui/art`).
pub fn catalogue() -> Vec<Asset> {
    vec![
        Asset {
            name: "land",
            what: "the middle of the landscape: ground, low fog, low shrubs and a few short trees; repeats across",
            where_used: "the window's background, along the bottom, all the way across",
            width: 560,
            height: LAND_HEIGHT,
            seed: 11,
            scale: 2,
            source: Source::Scene {
                build: land_middle,
                wrap: true,
                silhouette: false,
            },
        },
        Asset {
            name: "land-left",
            what: "the left end: a group of tall cypresses and a pair, shrubs at their feet, fog rising higher",
            where_used: "the window's background, at the left edge (under the sidebar)",
            width: 220,
            height: LAND_HEIGHT,
            seed: 12,
            scale: 2,
            source: Source::Scene {
                build: land_left,
                wrap: false,
                silhouette: true,
            },
        },
        Asset {
            name: "land-right",
            what: "the right end: a group of four tall cypresses and one on its own, shrubs, a small sun",
            where_used: "the window's background, at the right edge (under the settings column)",
            width: 240,
            height: LAND_HEIGHT,
            seed: 13,
            scale: 2,
            source: Source::Scene {
                build: land_right,
                wrap: false,
                silhouette: true,
            },
        },
    ]
}

/// The README written next to the files: what each is and how it's shown.
pub fn readme(assets: &[Asset]) -> String {
    let mut out = String::from(
        "Jardin's art, generated by crates/dither (jardin-dither generate ui/art). Don't edit these by hand:\n\
         change crates/dither/src/art.rs and generate again; `jardin-dither check ui/art` says if they're stale.\n\n\
         Each PNG is 1 bit per pixel: one colour or fully transparent, tone only from how many pixels are set\n\
         (Floyd-Steinberg error diffusion). The UI uses them as CSS mask-image over a background-color, so one\n\
         file serves the light and the dark theme, and scales them by a whole number with image-rendering: pixelated.\n\n\
         Together they're one landscape along the bottom of the window (#scene, app.css): the middle repeats\n\
         across any width, and the two ends sit at the window's edges. Each end's -shape.png is where its\n\
         trees and shrubs are; the UI takes the middle's colours out from there, so nothing shows through them.\n\
         The layout (every tree's place and size) is fixed in art.rs; the seeds only change the grain.\n\n",
    );
    for a in assets {
        let mut files: Vec<String> = a
            .layers()
            .iter()
            .map(|(file, ink, _)| format!("{file} ({})", ink.css_var()))
            .collect();
        if let Some((file, _)) = a.silhouette() {
            files.push(format!("{file} (mask only)"));
        }
        out.push_str(&format!(
            "{} ({}x{} px, seed {}, shown at {}x): {}. Where: {}.\n    {}\n",
            a.name,
            a.width,
            a.height,
            a.seed,
            a.scale,
            a.what,
            a.where_used,
            files.join(", ")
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
    fn the_seed_moves_the_grain_never_a_tree() {
        // Above the ground (whose line wavers with the seed), the shapes are the same.
        let above = |m: &Mask| {
            (0..(GROUND as usize - 3))
                .flat_map(|y| (0..m.width()).map(move |x| (x, y)))
                .map(|(x, y)| m.get(x, y))
                .collect::<Vec<_>>()
        };
        for build in [
            land_left as fn(usize, usize, u64) -> Scene,
            land_right,
            land_middle,
        ] {
            let (a, b) = (build(200, LAND_HEIGHT, 1), build(200, LAND_HEIGHT, 2));
            assert!(
                above(&a.silhouette()) == above(&b.silhouette()),
                "the layout is the same for any seed"
            );
            assert!(
                a.render(dither_options(1)) != b.render(dither_options(2)),
                "the grain isn't"
            );
        }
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

    #[test]
    fn the_middle_repeats_without_a_seam() {
        let s = land_middle(560, LAND_HEIGHT, 11);
        for ink in [Ink::Blue, Ink::Green] {
            let f = s.field(ink).unwrap();
            for y in 0..LAND_HEIGHT {
                let (a, b) = (f.get(0, y), f.get(559, y));
                assert!(
                    (a - b).abs() < 0.35,
                    "{ink:?} row {y}: {a} vs {b} across the seam"
                );
            }
        }
        // Dithered, the columns either side of the seam carry the same density.
        for (_, mask) in s.render_wrapped(dither_options(11)) {
            let (l, r) = (
                mask.density_in(0, 100, 10, 140),
                mask.density_in(550, 100, 560, 140),
            );
            assert!((l - r).abs() < 0.12, "{l} vs {r}");
        }
    }

    #[test]
    fn the_ends_fade_into_the_middle() {
        // Away from the window's edge, an end has no fog of its own: the middle's takes over.
        let left = land_left(220, LAND_HEIGHT, 12);
        let blue = left.field(Ink::Blue).unwrap();
        let inner: f32 = (0..LAND_HEIGHT)
            .map(|y| (216..220).map(|x| blue.get(x, y)).sum::<f32>())
            .sum();
        assert!(inner < 0.01, "{inner}");
        let right = land_right(240, LAND_HEIGHT, 13);
        let blue = right.field(Ink::Blue).unwrap();
        let inner: f32 = (0..LAND_HEIGHT)
            .map(|y| (0..4).map(|x| blue.get(x, y)).sum::<f32>())
            .sum();
        assert!(inner < 0.01, "{inner}");
    }

    #[test]
    fn the_ends_are_taller_than_the_middle() {
        let tallest = |s: &Scene| {
            (0..LAND_HEIGHT)
                .find(|&y| (0..s.width()).any(|x| s.silhouette().get(x, y)))
                .unwrap()
        };
        let mid = land_middle(560, LAND_HEIGHT, 11);
        let mid_top = (0..LAND_HEIGHT)
            .find(|&y| (0..560).any(|x| mid.field(Ink::Green).unwrap().get(x, y) > 0.5))
            .unwrap();
        assert!(tallest(&land_left(220, LAND_HEIGHT, 12)) + 40 < mid_top);
        assert!(tallest(&land_right(240, LAND_HEIGHT, 13)) + 40 < mid_top);
    }
}
