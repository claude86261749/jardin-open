//! Jardin's art: what each picture is made of, its size and its seed.
//!
//! Everything is drawn small, dithered to 1 bit per colour, and shown scaled up by a whole
//! number (2× or 3×) with `image-rendering: pixelated`, so every pixel is the same size.

use crate::dither::{Mask, Options, Scan};
use crate::field::Field;
use crate::noise::Noise;
use crate::pngio;
use crate::scene::{Ball, Clump, Cypress, Ink, Scene};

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
pub const LAND_HEIGHT: usize = 112;
/// Where the ground starts, from the top of the landscape.
const GROUND: f32 = 104.0;
/// How much the density falls towards the top of the landscape: it fades up into the page.
const FADE_UP: f32 = 0.3;

/// Smoothstep from `a` to `b`: 0 before `a`, 1 after `b`.
fn ramp(a: f32, b: f32, v: f32) -> f32 {
    let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fog: sparse dots, thickest just over the ground and thinning upward until they dissolve
/// into the page. `ground` is the ground line at each x, `reach` how high the fog goes above it,
/// `amount` the share of pixels just over the ground, `weight` a factor per x (drifts, hollows).
fn fog(
    s: &mut Scene,
    grain: Noise,
    cell: (f32, f32),
    amount: f32,
    ground: impl Fn(f32) -> f32,
    reach: impl Fn(f32) -> f32,
    weight: impl Fn(f32) -> f32,
) {
    s.haze(Ink::Blue, |x, y| {
        let g = ground(x);
        if y >= g {
            return 0.0;
        }
        let u = (g - y) / reach(x);
        if u >= 1.0 {
            return 0.0;
        }
        let thin = (1.0 - u) * (1.0 - u);
        amount * weight(x) * thin * (0.35 + 1.3 * grain.fbm(x / cell.0, y / cell.1, 3))
    });
}

/// How a picture is shaded. Its pixels are darker than the page by day and lighter by night,
/// so by day the shadow side is the denser one, and by night the lit side: either way the
/// light comes from the upper left, and nothing is more than about half solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Day,
    Night,
}

impl Light {
    /// (lit side, shadow side) for a tone pair given as (light, dark) by day.
    fn tones(self, lit: f32, shadow: f32) -> (f32, f32) {
        match self {
            Light::Day => (lit, shadow),
            Light::Night => (shadow, lit),
        }
    }
}

/// What a tree looks like.
#[derive(Clone, Copy, Debug)]
enum Form {
    /// A cypress, leaning by this much (pixels per pixel of height).
    Column(f32),
    /// A round, bushy tree.
    Round,
    /// A broad, low one.
    Broad,
}

/// One tree of the layout: where it stands (x), how tall, how wide (a factor for a column, the
/// half width in pixels for the others), its form, and its depth (0 far .. 1 near: how dense).
#[derive(Clone, Copy, Debug)]
struct Tree {
    x: f32,
    h: f32,
    w: f32,
    form: Form,
    depth: f32,
}

const fn col(x: f32, h: f32, w: f32, lean: f32, depth: f32) -> Tree {
    Tree {
        x,
        h,
        w,
        form: Form::Column(lean),
        depth,
    }
}
const fn round(x: f32, h: f32, w: f32, depth: f32) -> Tree {
    Tree {
        x,
        h,
        w,
        form: Form::Round,
        depth,
    }
}
const fn broad(x: f32, h: f32, w: f32, depth: f32) -> Tree {
    Tree {
        x,
        h,
        w,
        form: Form::Broad,
        depth,
    }
}

/// A plant, painted as one shape.
#[derive(Clone, Copy, Debug)]
enum Plant {
    Column(Cypress),
    Clump(Clump),
}

impl crate::scene::Shape for Plant {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        match self {
            Plant::Column(c) => c.bounds(),
            Plant::Clump(c) => c.bounds(),
        }
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        match self {
            Plant::Column(c) => c.sample(x, y),
            Plant::Clump(c) => c.sample(x, y),
        }
    }
}

/// A tree of the layout as a shape, standing on the ground at `foot`. `near`: green and denser,
/// or blue in the fog. `strength` scales its density (aerial perspective), `id` fixes its bumps.
fn plant(t: &Tree, x: f32, foot: f32, near: bool, strength: f32, light: Light, id: u64) -> Plant {
    let k = strength * (0.6 + 0.4 * t.depth);
    match t.form {
        Form::Column(lean) => {
            let (lit, shadow) = if near { (0.24, 0.6) } else { (0.08, 0.34) };
            let (a, b) = light.tones(lit * k, shadow * k);
            Plant::Column(
                Cypress::new(x, foot, t.h, t.h / 6.0 * t.w, a, b)
                    .leaning(lean)
                    .bumpy(0.1, id),
            )
        }
        Form::Round | Form::Broad => {
            let (lit, shadow) = if near { (0.22, 0.58) } else { (0.07, 0.32) };
            let (a, b) = light.tones(lit * k, shadow * k);
            let (lumps, rise) = if matches!(t.form, Form::Round) {
                (0.1, 0.5)
            } else {
                (0.13, 0.42)
            };
            Plant::Clump(Clump {
                cx: x,
                cy: foot - t.h * rise,
                rx: t.w,
                ry: t.h * 0.5,
                lumps,
                id,
                lit: a,
                shade: b,
            })
        }
    }
}

/// A shrub tucked in at the ground: x, radius and depth.
fn bush(x: f32, r: f32, depth: f32, foot: f32, strength: f32, light: Light, id: u64) -> Clump {
    let k = strength * (0.6 + 0.4 * depth);
    let (a, b) = light.tones(0.22 * k, 0.58 * k);
    Clump {
        cx: x,
        cy: foot - r * 0.5,
        rx: r * 1.2,
        ry: r * 0.85,
        lumps: 0.14,
        id,
        lit: a,
        shade: b,
    }
}

/// Ground along a line (one value per column): a light dithered strip, with its own grain.
struct Earth {
    line: Vec<f32>,
    grain: Noise,
    cells: Option<u32>,
}

impl Earth {
    fn line_at(&self, x: f32) -> f32 {
        let i = (x.floor().max(0.0) as usize).min(self.line.len() - 1);
        self.line[i]
    }
}

impl crate::scene::Shape for Earth {
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let top = self.line.iter().copied().fold(f32::MAX, f32::min);
        (0.0, top - 1.0, self.line.len() as f32, LAND_HEIGHT as f32)
    }

    fn sample(&self, x: f32, y: f32) -> (f32, f32) {
        let gx = match self.cells {
            Some(c) => x / self.line.len() as f32 * c as f32,
            None => x / 8.0,
        };
        let tone = 0.3 + 0.2 * (self.grain.fbm(gx, y / 4.0, 2) - 0.5);
        ((y - self.line_at(x) + 0.5).clamp(0.0, 1.0), tone)
    }
}

/// Fades the whole picture upward: full density on the ground, less towards the top.
fn fade_up(s: &mut Scene) {
    s.scale_rows(|y| 1.0 - FADE_UP * ramp(GROUND, 0.0, y));
}

// The landscape is laid out by hand: every tree and shrub has its place, size, form and lean
// here, and its outline a fixed id. The seed only moves the grain of the fog and the dithering.
//
// It comes in three parts:
// - the middle, which repeats across any width: rolling ground, fog in drifts that gathers in
//   the hollows, shrubs tucked in, and a few small trees and clumps, calm and faint behind the
//   conversation;
// - the left and right ends, fixed to the window's edges, each on a rise: the tallest trees, in
//   clusters that overlap and half-hide each other, some cut by the window's edge; fainter the
//   further they stand from it. They don't mirror each other. The UI uses each end's silhouette
//   to take the middle's colours out from behind it.
//
// It's a backdrop: low, sparse (the densest part is about half solid), in colours close to the
// page's (tokens.css: --land-*).

/// How faint the middle's trees are, next to the ends' nearest ones.
const MID_STRENGTH: f32 = 0.72;

const MID_FAR: [Tree; 8] = [
    col(52.0, 19.0, 1.0, -0.02, 0.8),
    col(71.0, 14.0, 0.9, 0.03, 0.7),
    round(148.0, 10.0, 9.0, 0.7),
    col(251.0, 17.0, 1.1, 0.03, 0.8),
    broad(330.0, 9.0, 22.0, 0.6),
    col(392.0, 22.0, 0.95, -0.01, 0.85),
    col(409.0, 15.0, 0.85, -0.04, 0.7),
    round(520.0, 11.0, 8.0, 0.75),
];
const MID_NEAR: [Tree; 6] = [
    col(198.0, 25.0, 1.0, 0.03, 0.9),
    round(214.0, 14.0, 8.0, 0.85),
    broad(318.0, 10.0, 19.0, 0.7),
    col(472.0, 19.0, 0.8, 0.05, 0.8),
    col(458.0, 28.0, 1.05, -0.02, 1.0),
    round(488.0, 12.0, 7.0, 0.85),
];
/// Shrubs of the middle: x, radius, depth.
const MID_SHRUBS: [(f32, f32, f32); 12] = [
    (108.0, 5.5, 0.8),
    (121.0, 4.0, 0.7),
    (190.0, 5.0, 0.9),
    (206.0, 6.5, 1.0),
    (224.0, 4.5, 0.8),
    (288.0, 4.5, 0.7),
    (334.0, 4.0, 0.8),
    (450.0, 5.0, 0.9),
    (481.0, 6.0, 1.0),
    (497.0, 4.0, 0.8),
    (540.0, 5.0, 0.8),
    (553.0, 3.5, 0.7),
];

/// The middle's ground line: a gentle, uneven rise and fall that repeats every `period`. Fixed,
/// not seeded: the trees stand on it.
fn mid_ground(x: f32, period: f32) -> f32 {
    let swell = Noise::new(0x6A2D).periodic(Some(3), None);
    let ripple = Noise::new(0x6A2E).periodic(Some(9), None);
    let u = x / period;
    GROUND - 1.0 + 7.0 * (swell.fbm1(u * 3.0, 2) - 0.5) + 1.6 * (ripple.fbm1(u * 9.0, 1) - 0.5)
}

/// The middle of the landscape, `width` wide, repeating across.
pub fn land_middle(width: usize, height: usize, seed: u64, light: Light) -> Scene {
    let w = width as f32;
    let mut s = Scene::new(width, height);
    let ground = |x: f32| mid_ground(x.rem_euclid(w), w);
    let drift = Noise::new(0x6A30).periodic(Some(4), None);
    let reach_line = Noise::new(0x6A31).periodic(Some(14), None);
    let grain = Noise::new(seed ^ 0x72).periodic(Some((width / 20) as u32), None);
    fog(
        &mut s,
        grain,
        (20.0, 12.0),
        0.06,
        ground,
        |x| 40.0 * (0.8 + 0.4 * reach_line.fbm1(x / w * 14.0, 2)),
        // Drifts, and more where the ground dips.
        |x| {
            (2.4 * (drift.fbm1(x / w * 4.0, 2) - 0.3)).max(0.05)
                * (1.0 + 0.15 * (ground(x) - GROUND)).max(0.3)
        },
    );
    for (i, t) in MID_FAR.iter().enumerate() {
        s.paint_wrapped(
            Ink::Blue,
            plant(
                t,
                t.x,
                ground(t.x) + 1.0,
                false,
                MID_STRENGTH,
                light,
                100 + i as u64,
            ),
        );
    }
    for (i, t) in MID_NEAR.iter().enumerate() {
        s.paint_wrapped(
            Ink::Green,
            plant(
                t,
                t.x,
                ground(t.x) + 1.5,
                true,
                MID_STRENGTH,
                light,
                200 + i as u64,
            ),
        );
    }
    for (i, &(x, r, d)) in MID_SHRUBS.iter().enumerate() {
        s.paint_wrapped(
            Ink::Green,
            bush(
                x,
                r,
                d,
                ground(x) + 1.0,
                MID_STRENGTH,
                light,
                300 + i as u64,
            ),
        );
    }
    let earth = Earth {
        line: (0..width).map(|x| ground(x as f32 + 0.5)).collect(),
        grain: Noise::new(seed ^ 0x62).periodic(Some(70), None),
        cells: Some(70),
    };
    s.paint(Ink::Green, &earth);
    fade_up(&mut s);
    s
}

/// One end of the landscape: what stands where (x measured from the window's edge inwards).
struct End {
    far: &'static [Tree],
    /// Painted back to front: later ones stand in front of earlier ones.
    near: &'static [Tree],
    shrubs: &'static [(f32, f32, f32)],
    sun: Option<(f32, f32, f32)>,
    /// How high the ground rises at the window's edge, and its bumps (a fixed id).
    rise: f32,
    id: u64,
    /// How high its fog rises above the ground: at the window's edge, and where it ends inwards.
    fog_reach: (f32, f32),
}

const LEFT_END: End = End {
    far: &[
        col(74.0, 58.0, 1.0, -0.02, 0.9),
        round(150.0, 22.0, 12.0, 0.8),
        col(196.0, 30.0, 0.9, 0.03, 0.8),
    ],
    // A cluster at the edge, the first half cut by it; a gap; a tall one with a shorter one
    // behind; a broad low tree; a small one leaning out towards the middle.
    near: &[
        col(130.0, 54.0, 0.85, -0.02, 0.75),
        col(-6.0, 82.0, 1.1, 0.02, 0.85),
        col(24.0, 70.0, 0.9, -0.03, 1.0),
        round(50.0, 40.0, 15.0, 0.9),
        col(112.0, 76.0, 1.0, 0.035, 0.95),
        broad(166.0, 14.0, 26.0, 0.75),
        col(194.0, 34.0, 0.9, 0.04, 0.65),
    ],
    shrubs: &[
        (8.0, 7.0, 1.0),
        (36.0, 9.5, 1.0),
        (62.0, 6.5, 0.9),
        (96.0, 8.0, 0.9),
        (122.0, 6.0, 0.85),
        (146.0, 9.0, 0.85),
        (182.0, 5.5, 0.7),
        (206.0, 4.0, 0.6),
    ],
    sun: None,
    rise: 12.0,
    id: 0x1E,
    fog_reach: (84.0, 40.0),
};

const RIGHT_END: End = End {
    far: &[
        col(40.0, 46.0, 1.0, 0.01, 0.85),
        broad(100.0, 12.0, 24.0, 0.7),
        col(168.0, 40.0, 0.9, -0.03, 0.75),
        round(214.0, 14.0, 9.0, 0.6),
    ],
    // A round tree half cut by the edge, the tallest cypress just in from it with two others
    // around, a round one; a gap; one on its own and a broad low one.
    near: &[
        col(70.0, 58.0, 0.8, 0.05, 0.85),
        round(-4.0, 34.0, 16.0, 0.85),
        col(14.0, 64.0, 0.95, 0.03, 0.9),
        col(34.0, 86.0, 1.05, -0.02, 1.0),
        round(98.0, 30.0, 14.0, 0.8),
        col(150.0, 50.0, 0.95, -0.04, 0.7),
        broad(180.0, 12.0, 22.0, 0.6),
    ],
    shrubs: &[
        (4.0, 8.0, 1.0),
        (26.0, 10.0, 1.0),
        (54.0, 7.5, 0.9),
        (84.0, 9.0, 0.9),
        (116.0, 6.0, 0.8),
        (138.0, 5.0, 0.75),
        (160.0, 7.0, 0.7),
        (200.0, 5.5, 0.6),
    ],
    sun: Some((128.0, 22.0, 4.0)),
    rise: 9.0,
    id: 0x2E,
    fog_reach: (70.0, 40.0),
};

/// Paints one end. `mirror`: the edge is on the right (x counts from the right).
fn land_end(
    width: usize,
    height: usize,
    seed: u64,
    end: &End,
    mirror: bool,
    light: Light,
) -> Scene {
    let w = width as f32;
    let at = |x: f32| if mirror { w - x } else { x };
    let from_edge = |x: f32| if mirror { w - x } else { x };
    // The ground rises towards the window's edge; inwards it sinks below the middle's, so the
    // middle's ground carries on above it.
    let bumps = Noise::new(end.id);
    let ground = |x: f32| {
        let e = from_edge(x);
        GROUND + 4.0
            - end.rise * (1.0 - ramp(0.0, 0.8 * w, e))
            - 2.2 * (bumps.fbm1(e / 26.0, 2) - 0.5)
    };
    let mut s = Scene::new(width, height);
    let grain = Noise::new(seed ^ 0x81);
    let drift = Noise::new(end.id ^ 0x5A);
    let (edge_reach, inner_reach) = end.fog_reach;
    fog(
        &mut s,
        grain,
        (20.0, 12.0),
        0.08,
        ground,
        |x| edge_reach + (inner_reach - edge_reach) * ramp(0.0, w, from_edge(x)),
        |x| {
            (1.0 - ramp(0.45 * w, 0.92 * w, from_edge(x)))
                * (0.3 + 1.4 * drift.fbm1(from_edge(x) / 40.0, 2))
        },
    );
    // Aerial perspective: the further from the window's edge, the fainter, down to the middle's.
    let strength = |e: f32| 1.0 - (1.0 - MID_STRENGTH) * ramp(0.0, w, e.max(0.0));
    if let Some((x, y, r)) = end.sun {
        // The faintest thing in the picture, the same by day and by night.
        s.paint(Ink::Accent, &Ball::new(at(x), y, r, 0.3, 0.3));
    }
    let id = end.id * 1000;
    for (i, t) in end.far.iter().enumerate() {
        let x = at(t.x);
        s.paint(
            Ink::Blue,
            &plant(
                t,
                x,
                ground(x) + 1.0,
                false,
                strength(t.x),
                light,
                id + i as u64,
            ),
        );
    }
    for (i, t) in end.near.iter().enumerate() {
        let x = at(t.x);
        s.paint(
            Ink::Green,
            &plant(
                t,
                x,
                ground(x) + 1.5,
                true,
                strength(t.x),
                light,
                id + 100 + i as u64,
            ),
        );
    }
    for (i, &(x, r, d)) in end.shrubs.iter().enumerate() {
        let x = at(x);
        s.paint(
            Ink::Green,
            &bush(
                x,
                r,
                d,
                ground(x) + 1.0,
                strength(from_edge(x)),
                light,
                id + 200 + i as u64,
            ),
        );
    }
    let earth = Earth {
        line: (0..width).map(|x| ground(x as f32 + 0.5)).collect(),
        grain: Noise::new(seed ^ 0x62),
        cells: None,
    };
    s.paint(Ink::Green, &earth);
    fade_up(&mut s);
    s
}

/// The left end of the landscape (under the sidebar).
pub fn land_left(width: usize, height: usize, seed: u64, light: Light) -> Scene {
    land_end(width, height, seed, &LEFT_END, false, light)
}

/// The right end of the landscape (under the settings column).
pub fn land_right(width: usize, height: usize, seed: u64, light: Light) -> Scene {
    land_end(width, height, seed, &RIGHT_END, true, light)
}

fn land_middle_day(w: usize, h: usize, seed: u64) -> Scene {
    land_middle(w, h, seed, Light::Day)
}
fn land_middle_night(w: usize, h: usize, seed: u64) -> Scene {
    land_middle(w, h, seed, Light::Night)
}
fn land_left_day(w: usize, h: usize, seed: u64) -> Scene {
    land_left(w, h, seed, Light::Day)
}
fn land_left_night(w: usize, h: usize, seed: u64) -> Scene {
    land_left(w, h, seed, Light::Night)
}
fn land_right_day(w: usize, h: usize, seed: u64) -> Scene {
    land_right(w, h, seed, Light::Day)
}
fn land_right_night(w: usize, h: usize, seed: u64) -> Scene {
    land_right(w, h, seed, Light::Night)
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
    let part = |name, what, where_used, width, seed, build, wrap, silhouette| Asset {
        name,
        what,
        where_used,
        width,
        height: LAND_HEIGHT,
        seed,
        scale: 2,
        source: Source::Scene {
            build,
            wrap,
            silhouette,
        },
    };
    vec![
        part(
            "land",
            "the middle of the landscape: a light ground, low fog, low shrubs and a few short faint trees; repeats across",
            "the window's background, along the bottom, all the way across (light theme)",
            560,
            11,
            land_middle_day as Build,
            true,
            false,
        ),
        part(
            "land-left",
            "the left end: two cypresses by the edge, one on its own and a short one, shrubs at their feet, fog rising higher",
            "the window's background, at the left edge (light theme)",
            220,
            12,
            land_left_day as Build,
            false,
            true,
        ),
        part(
            "land-right",
            "the right end: three cypresses by the edge and one on its own, shrubs, a faint sun",
            "the window's background, at the right edge (light theme)",
            240,
            13,
            land_right_day as Build,
            false,
            true,
        ),
        part(
            "land-night",
            "the middle, shaded for the dark theme (denser on the lit side)",
            "the window's background (dark theme)",
            560,
            11,
            land_middle_night as Build,
            true,
            false,
        ),
        part(
            "land-left-night",
            "the left end, shaded for the dark theme",
            "the window's background, at the left edge (dark theme)",
            220,
            12,
            land_left_night as Build,
            false,
            false,
        ),
        part(
            "land-right-night",
            "the right end, shaded for the dark theme",
            "the window's background, at the right edge (dark theme)",
            240,
            13,
            land_right_night as Build,
            false,
            false,
        ),
    ]
}

/// What builds a scene.
type Build = fn(usize, usize, u64) -> Scene;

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
         The -night files are the same pictures shaded for the dark theme (they share the day's shapes).\n\
         The layout (every tree's place and size) is fixed in art.rs; the seeds only change the grain.\n\
         It's a backdrop: low, sparse, in colours close to the page's (tokens.css: --land-green, --land-blue,\n\
         --land-accent).\n\n",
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
            land_left_day as Build,
            land_right_day,
            land_middle_day,
            land_left_night,
            land_right_night,
            land_middle_night,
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
        let s = land_middle(560, LAND_HEIGHT, 11, Light::Day);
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
                mask.density_in(0, 70, 10, LAND_HEIGHT),
                mask.density_in(550, 70, 560, LAND_HEIGHT),
            );
            assert!((l - r).abs() < 0.12, "{l} vs {r}");
        }
    }

    #[test]
    fn the_ends_fade_into_the_middle() {
        // Away from the window's edge, an end has no fog of its own: the middle's takes over.
        let left = land_left(220, LAND_HEIGHT, 12, Light::Day);
        let blue = left.field(Ink::Blue).unwrap();
        let inner: f32 = (0..LAND_HEIGHT)
            .map(|y| (216..220).map(|x| blue.get(x, y)).sum::<f32>())
            .sum();
        assert!(inner < 0.01, "{inner}");
        let right = land_right(240, LAND_HEIGHT, 13, Light::Day);
        let blue = right.field(Ink::Blue).unwrap();
        let inner: f32 = (0..LAND_HEIGHT)
            .map(|y| (0..4).map(|x| blue.get(x, y)).sum::<f32>())
            .sum();
        assert!(inner < 0.01, "{inner}");
    }

    #[test]
    fn the_ends_are_taller_than_the_middle() {
        let tallest = |s: &Scene| {
            let m = s.silhouette();
            (0..LAND_HEIGHT)
                .find(|&y| (0..m.width()).any(|x| m.get(x, y)))
                .unwrap()
        };
        let mid = tallest(&land_middle(560, LAND_HEIGHT, 11, Light::Day));
        assert!(tallest(&land_left(220, LAND_HEIGHT, 12, Light::Day)) + 30 < mid);
        assert!(tallest(&land_right(240, LAND_HEIGHT, 13, Light::Day)) + 30 < mid);
    }

    #[test]
    fn it_is_a_backdrop() {
        // Nowhere more than about half solid, and the ground a light strip.
        for a in catalogue() {
            let scene = match a.source {
                Source::Scene { build, .. } => build(a.width, a.height, a.seed),
                Source::Field(..) => continue,
            };
            for ink in Ink::ALL {
                if let Some(f) = scene.field(ink) {
                    let max = f.values().iter().copied().fold(0.0f32, f32::max);
                    assert!(max <= 0.62, "{} {ink:?}: densest {max}", a.name);
                }
            }
            for (_, _, m) in a.layers() {
                assert!(
                    m.density_in(0, 0, a.width, 8) < 0.02,
                    "{}: the top fades into the page",
                    a.name
                );
            }
        }
        let ground =
            land_middle(560, LAND_HEIGHT, 11, Light::Day).render_wrapped(dither_options(11));
        let (_, green) = ground.iter().find(|(ink, _)| *ink == Ink::Green).unwrap();
        let d = green.density_in(0, LAND_HEIGHT - 6, 560, LAND_HEIGHT);
        assert!((0.15..0.45).contains(&d), "the ground is light: {d}");
    }

    #[test]
    fn night_is_lit_from_the_same_side() {
        // By day the shadow side (right) is the denser, by night the lit side (left): light
        // pixels on a dark page.
        let tree = |light| {
            let mut s = Scene::new(60, LAND_HEIGHT);
            s.paint(
                Ink::Green,
                &plant(
                    &col(30.0, 90.0, 1.0, 0.0, 1.0),
                    30.0,
                    100.0,
                    true,
                    1.0,
                    light,
                    1,
                ),
            );
            let (_, m) = s.render(Options::default()).remove(0);
            (m.density_in(20, 50, 27, 100), m.density_in(33, 50, 40, 100))
        };
        let (day_left, day_right) = tree(Light::Day);
        let (night_left, night_right) = tree(Light::Night);
        assert!(day_right > day_left + 0.2, "{day_left} {day_right}");
        assert!(night_left > night_right + 0.2, "{night_left} {night_right}");
    }

    #[test]
    fn day_and_night_share_their_shapes() {
        for (day, night) in [
            (land_left_day as Build, land_left_night as Build),
            (land_right_day, land_right_night),
            (land_middle_day, land_middle_night),
        ] {
            assert!(
                day(220, LAND_HEIGHT, 5).silhouette() == night(220, LAND_HEIGHT, 5).silhouette()
            );
        }
    }
}
