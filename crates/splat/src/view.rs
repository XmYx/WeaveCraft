//! What the viewer shows and how: spherical-harmonic band, tone mapping, exposure, field of view,
//! the overlays (grid plane, bounding box, camera poses, selection) and picking.
//!
//! Drawing goes through the CPU reference renderer in `weavecraft-nodes` (EWA splatting): the
//! scene is turned into plain splats whose colour is the spherical-harmonic colour seen from the
//! eye, tone mapped. Overlays are returned as world-space line segments for the app to project
//! with the same [`OrbitView`] and draw.

use serde::{Deserialize, Serialize};
use weavecraft_nodes::{Image, OrbitView, Splat, Splats, render_orbit};
use weavecraft_splat_format::sh;

use crate::math::{self, V3};
use crate::scene::{CameraPose, LOCKED, SELECTED, Scene};

/// How scene-linear colour becomes display colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToneMap {
    /// Clipped at white.
    #[default]
    Linear,
    /// `c / (1 + c)`: highlights roll off smoothly.
    Reinhard,
    /// A film-like S-curve.
    Filmic,
}

impl ToneMap {
    pub const ALL: [ToneMap; 3] = [ToneMap::Linear, ToneMap::Reinhard, ToneMap::Filmic];

    pub fn label(self) -> &'static str {
        match self {
            ToneMap::Linear => "Linear",
            ToneMap::Reinhard => "Soft",
            ToneMap::Filmic => "Filmic",
        }
    }

    /// `c` times `2^exposure`, tone mapped, 0..1.
    pub fn apply(self, c: [f32; 3], exposure: f32) -> [f32; 3] {
        let gain = 2f32.powf(if exposure.is_finite() { exposure.clamp(-8.0, 8.0) } else { 0.0 });
        c.map(|v| {
            let v = (v * gain).max(0.0);
            let out = match self {
                ToneMap::Linear => v,
                ToneMap::Reinhard => v / (1.0 + v),
                ToneMap::Filmic => (v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14),
            };
            out.clamp(0.0, 1.0)
        })
    }
}

/// Which plane the grid lies in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridPlane {
    /// X and Z, under the scene.
    #[default]
    Floor,
    /// X and Y, behind it.
    Wall,
    /// Y and Z, beside it.
    Side,
}

impl GridPlane {
    pub const ALL: [GridPlane; 3] = [GridPlane::Floor, GridPlane::Wall, GridPlane::Side];

    pub fn label(self) -> &'static str {
        match self {
            GridPlane::Floor => "Floor (XZ)",
            GridPlane::Wall => "Wall (XY)",
            GridPlane::Side => "Side (YZ)",
        }
    }

    /// The two axes the grid spans and the one it is perpendicular to.
    fn axes(self) -> (usize, usize, usize) {
        match self {
            GridPlane::Floor => (0, 2, 1),
            GridPlane::Wall => (0, 1, 2),
            GridPlane::Side => (1, 2, 0),
        }
    }
}

/// How each splat is drawn: whole, as its centre point, or faint with its outline ring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    #[default]
    Splats,
    /// Every splat as a small solid dot at its centre: shows where splats are, and floaters.
    Centres,
    /// Splats drawn faint, with a ring around each one's two largest axes ([`ring_loops`]).
    Rings,
}

impl Look {
    pub const ALL: [Look; 3] = [Look::Splats, Look::Centres, Look::Rings];

    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            Look::Splats => "Splats",
            Look::Centres => "Centres",
            Look::Rings => "Rings",
        }
    }
}

/// The most rings drawn at once (the rest are thinned evenly).
pub const MAX_RINGS: usize = 4000;
/// Points on each ring.
const RING_POINTS: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewSettings {
    /// The highest spherical-harmonic band used for colour (0 to 3).
    pub sh_degree: u8,
    pub tone: ToneMap,
    /// Exposure in stops.
    pub exposure: f32,
    /// Vertical field of view in degrees.
    pub fov_deg: f32,
    /// Background grey, 0..1.
    pub background: f32,
    pub show_grid: bool,
    pub grid_plane: GridPlane,
    pub show_bounds: bool,
    pub show_cameras: bool,
    pub show_selection: bool,
    /// Most splats drawn at once (the rest are thinned, evenly).
    pub max_splats: usize,
    /// Splats, centres or rings.
    #[serde(default)]
    pub look: Look,
    /// Draw on the graphics card (falls back to the processor when there is none).
    #[serde(default = "yes")]
    pub use_gpu: bool,
    /// How the graphics card resolves transparency.
    #[serde(default)]
    pub transparency: Transparency,
    /// Anti-aliased splats on the graphics card.
    #[serde(default)]
    pub antialias: bool,
    /// The most splats on the graphics card at once; larger scenes stream in cells with levels of
    /// detail.
    #[serde(default = "gpu_budget")]
    pub gpu_budget: usize,
}

fn yes() -> bool {
    true
}

fn gpu_budget() -> usize {
    DEFAULT_GPU_BUDGET
}

/// The graphics card's splat budget unless changed: larger scenes stream.
pub const DEFAULT_GPU_BUDGET: usize = 8_000_000;
/// The most splats the viewer prepares for the graphics card.
pub const MAX_GPU_SPLATS: usize = 1 << 25;

/// How transparency is resolved on the graphics card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transparency {
    /// Sorted back to front: exact.
    #[default]
    Sorted,
    /// Sort-free and averaged over samples: faster on huge scenes, a little grainy.
    Stochastic,
    /// Stochastic for very large scenes and while the view moves, sorted otherwise.
    Automatic,
}

impl Transparency {
    pub const ALL: [Transparency; 3] = [Transparency::Sorted, Transparency::Stochastic, Transparency::Automatic];

    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            Transparency::Sorted => "Sorted",
            Transparency::Stochastic => "Stochastic",
            Transparency::Automatic => "Automatic",
        }
    }
}

impl Default for ViewSettings {
    fn default() -> Self {
        ViewSettings {
            sh_degree: 3,
            tone: ToneMap::Linear,
            exposure: 0.0,
            fov_deg: 50.0,
            background: 0.08,
            show_grid: true,
            grid_plane: GridPlane::Floor,
            show_bounds: false,
            show_cameras: true,
            show_selection: true,
            max_splats: 200_000,
            look: Look::Splats,
            use_gpu: true,
            transparency: Transparency::Sorted,
            antialias: false,
            gpu_budget: DEFAULT_GPU_BUDGET,
        }
    }
}

impl ViewSettings {
    /// Every number made usable.
    pub fn sanitized(mut self) -> ViewSettings {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.sh_degree = self.sh_degree.min(3);
        self.exposure = fin(self.exposure, 0.0).clamp(-8.0, 8.0);
        self.fov_deg = fin(self.fov_deg, 50.0).clamp(5.0, 150.0);
        self.background = fin(self.background, 0.08).clamp(0.0, 1.0);
        self.max_splats = self.max_splats.clamp(1000, weavecraft_nodes::value::MAX_SPLATS);
        self.gpu_budget = self.gpu_budget.clamp(100_000, MAX_GPU_SPLATS);
        self
    }
}

/// The scene as plain splats for the renderer, coloured as seen from `eye`.
pub fn build_splats(scene: &Scene, s: &ViewSettings, eye: V3, highlight: [f32; 3]) -> Splats {
    let cap = s.clone().sanitized().max_splats;
    build_capped(scene, s, eye, highlight, cap)
}

/// [`build_splats`] thinned to at most about `cap` splats instead of the settings' count (the
/// graphics-card viewer draws far more than the processor can).
pub fn build_capped(scene: &Scene, s: &ViewSettings, eye: V3, highlight: [f32; 3], cap: usize) -> Splats {
    let s = s.clone().sanitized();
    let total: usize = scene.objects.iter().filter(|o| o.visible).map(|o| o.len()).sum();
    let step = total.div_ceil(cap.max(1)).max(1);
    let grow = (step as f32).sqrt().min(3.0);
    // a centre dot is a fixed small size against the whole scene
    let dot = scene.bounds().map_or(0.01, |(lo, hi)| (math::len(math::sub(hi, lo)) * 0.0015).max(1.0e-5));
    let mut items = Vec::with_capacity(total.min(s.max_splats) + 1024);
    for o in scene.objects.iter().filter(|o| o.visible) {
        let c = &o.cloud;
        for (k, i) in o.shown().enumerate() {
            let selected = o.flag(i, SELECTED);
            if step > 1 && k % step != 0 && !selected {
                continue;
            }
            let (Some(&pos), Some(&scale), Some(&rot), Some(&opacity), Some(&dc)) = (c.pos.get(i), c.scale.get(i), c.rot.get(i), c.opacity.get(i), c.dc.get(i))
            else {
                continue;
            };
            let dir = math::unit(math::sub(pos, eye)).unwrap_or([0.0, 0.0, 1.0]);
            let raw = sh::color(dc, c.sh_of(i), c.sh_degree, s.sh_degree, dir);
            let mut color = s.tone.apply(raw, s.exposure);
            if o.flag(i, LOCKED) {
                let l = 0.3 * color[0] + 0.59 * color[1] + 0.11 * color[2];
                color = color.map(|v| v * 0.65 + l * 0.35);
            }
            if selected && s.show_selection {
                color = std::array::from_fn(|k| color[k] * 0.4 + highlight[k] * 0.6);
            }
            let (scale, opacity) = match s.look {
                Look::Splats => (if selected { scale } else { scale.map(|v| v * grow) }, opacity),
                Look::Centres => ([dot; 3], 1.0),
                Look::Rings => (scale, opacity * 0.35),
            };
            items.push(Splat { pos, scale, rot, color, opacity });
        }
    }
    Splats { items }
}

/// Whether `p` lies inside the closed polygon `poly` (even-odd rule; any winding).
pub fn in_polygon(p: [f32; 2], poly: &[[f32; 2]]) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for (i, a) in poly.iter().enumerate() {
        let Some(b) = poly.get(j) else { break };
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if p[0] < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// The outline of each drawn splat for the Rings look, in world space: a closed loop two standard
/// deviations out along the splat's two largest axes. At most [`MAX_RINGS`], thinned evenly,
/// selected splats first.
pub fn ring_loops(scene: &Scene) -> Vec<Vec<V3>> {
    let total: usize = scene.objects.iter().filter(|o| o.visible).map(|o| o.len()).sum();
    let step = total.div_ceil(MAX_RINGS).max(1);
    let mut out = Vec::new();
    for o in scene.objects.iter().filter(|o| o.visible) {
        let c = &o.cloud;
        for (k, i) in o.shown().enumerate() {
            if out.len() >= MAX_RINGS {
                return out;
            }
            if step > 1 && k % step != 0 && !o.flag(i, SELECTED) {
                continue;
            }
            let (Some(&pos), Some(&scale), Some(&rot)) = (c.pos.get(i), c.scale.get(i), c.rot.get(i)) else { continue };
            let m = math::quat_to_mat(rot);
            // the two largest axes: drop the smallest
            let small = (0..3).min_by(|&a, &b| scale[a].total_cmp(&scale[b])).unwrap_or(2);
            let mut axes = (0..3).filter(|&a| a != small).map(|a| math::scale([m[0][a], m[1][a], m[2][a]], 2.0 * math::fin(scale[a]).abs()));
            let (Some(u), Some(v)) = (axes.next(), axes.next()) else { continue };
            let ring = (0..=RING_POINTS)
                .map(|p| {
                    let t = p as f32 / RING_POINTS as f32 * std::f32::consts::TAU;
                    math::add(pos, math::add(math::scale(u, t.cos()), math::scale(v, t.sin())))
                })
                .collect();
            out.push(ring);
        }
    }
    out
}

/// Draws the scene: `view` with the settings' field of view, into a `w`×`h` picture.
pub fn render(scene: &Scene, s: &ViewSettings, view: &OrbitView, w: u32, h: u32, highlight: [f32; 3]) -> Image {
    let s = s.clone().sanitized();
    let mut v = view.sanitized();
    v.fov_deg = s.fov_deg;
    let splats = build_splats(scene, &s, v.eye(), highlight);
    render_orbit(&splats, &v, w, h, s.background)
}

/// A view that fits the box in the picture (the whole thing when there is no box).
pub fn frame(bounds: Option<([f32; 3], [f32; 3])>, fov_deg: f32) -> OrbitView {
    let (lo, hi) = bounds.unwrap_or(([-1.0; 3], [1.0; 3]));
    let target = std::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
    let radius = (0.5 * math::len(math::sub(hi, lo))).max(1e-3);
    let half = (fov_deg.clamp(5.0, 150.0).to_radians() * 0.5).sin().max(0.05);
    OrbitView { target, distance: (radius / half * 1.1).clamp(1e-3, 1.0e6), fov_deg, ..OrbitView::default() }
}

/// A splat found under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub object: usize,
    pub index: usize,
    pub pos: V3,
    pub depth: f32,
}

/// The nearest drawn splat under pixel `px` of a `w`×`h` picture (about 8 pixels of slack, or
/// the splat's own size when larger).
pub fn pick(scene: &Scene, s: &ViewSettings, view: &OrbitView, w: u32, h: u32, px: [f32; 2]) -> Option<Hit> {
    let s = s.clone().sanitized();
    let mut v = view.sanitized();
    v.fov_deg = s.fov_deg;
    let (o, d) = v.ray(w, h, px);
    let focal = h.max(1) as f32 * 0.5 / (s.fov_deg.to_radians() * 0.5).tan();
    let slack = 8.0 / focal.max(1.0);
    let mut best: Option<Hit> = None;
    for (oi, obj) in scene.objects.iter().enumerate().filter(|(_, o)| o.visible) {
        for i in obj.shown() {
            let (Some(&p), Some(&a), Some(sc)) = (obj.cloud.pos.get(i), obj.cloud.opacity.get(i), obj.cloud.scale.get(i)) else { continue };
            if a < 0.15 {
                continue;
            }
            let rel = math::sub(p, o);
            let t = math::dot(rel, d);
            if t <= 1e-3 || best.is_some_and(|b| b.depth <= t) {
                continue;
            }
            let perp = math::len(math::sub(rel, math::scale(d, t)));
            let size = sc.iter().fold(0.0f32, |m, v| m.max(*v));
            if perp <= (2.0 * size).max(t * slack) {
                best = Some(Hit { object: oi, index: i, pos: p, depth: t });
            }
        }
    }
    best
}

/// A line in world space.
pub type Segment = (V3, V3);

/// The grid in `plane`, spaced to suit the scene's size, on the scene's near side of the plane.
pub fn grid_segments(bounds: Option<(V3, V3)>, plane: GridPlane) -> Vec<Segment> {
    let (lo, hi) = bounds.unwrap_or(([-5.0; 3], [5.0; 3]));
    let (a, b, n) = plane.axes();
    let span = (hi[a] - lo[a]).max(hi[b] - lo[b]).max(1e-3);
    let raw = span / 10.0;
    let mag = 10f32.powf(raw.log10().floor());
    let norm = raw / mag;
    let mut step = mag
        * if norm < 1.5 {
            1.0
        } else if norm < 3.5 {
            2.0
        } else if norm < 7.5 {
            5.0
        } else {
            10.0
        };
    if !(step.is_finite() && step > 0.0) {
        step = 1.0;
    }
    let lines = |lo: f32, hi: f32| -> Vec<f32> {
        let first = (lo / step).floor() as i64 - 1;
        let last = (hi / step).ceil() as i64 + 1;
        (first..=last).take(200).map(|k| k as f32 * step).collect()
    };
    let (xs, ys) = (lines(lo[a], hi[a]), lines(lo[b], hi[b]));
    let (x0, x1) = (xs.first().copied().unwrap_or(0.0), xs.last().copied().unwrap_or(0.0));
    let (y0, y1) = (ys.first().copied().unwrap_or(0.0), ys.last().copied().unwrap_or(0.0));
    let at = |u: f32, v: f32| -> V3 {
        let mut p = [0.0; 3];
        p[a] = u;
        p[b] = v;
        p[n] = lo[n];
        p
    };
    let mut out = Vec::with_capacity(xs.len() + ys.len());
    out.extend(xs.iter().map(|x| (at(*x, y0), at(*x, y1))));
    out.extend(ys.iter().map(|y| (at(x0, *y), at(x1, *y))));
    out
}

/// The twelve edges of the box.
pub fn bounds_segments(lo: V3, hi: V3) -> Vec<Segment> {
    let c = |i: usize| -> V3 { [if i & 1 == 0 { lo[0] } else { hi[0] }, if i & 2 == 0 { lo[1] } else { hi[1] }, if i & 4 == 0 { lo[2] } else { hi[2] }] };
    let mut out = Vec::with_capacity(12);
    for i in 0..8usize {
        for bit in [1usize, 2, 4] {
            if i & bit == 0 {
                out.push((c(i), c(i | bit)));
            }
        }
    }
    out
}

/// A camera drawn as a pyramid: the apex at the eye and the picture's frame `size` ahead
/// (the camera looks along its +Z, with +X right and +Y up).
pub fn camera_segments(c: &CameraPose, size: f32) -> Vec<Segment> {
    let r = math::quat_to_mat(c.rot);
    let col = |k: usize| -> V3 { [r[0][k], r[1][k], r[2][k]] };
    let (right, up, fwd) = (col(0), col(1), col(2));
    let half_h = size * (c.fov_deg.clamp(5.0, 150.0).to_radians() * 0.5).tan();
    let half_w = half_h * 16.0 / 9.0;
    let centre = math::add(c.pos, math::scale(fwd, size));
    let corner = |sx: f32, sy: f32| math::add(centre, math::add(math::scale(right, sx * half_w), math::scale(up, sy * half_h)));
    let k = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
    let mut out: Vec<Segment> = k.iter().map(|p| (c.pos, *p)).collect();
    out.extend((0..4).map(|i| (k[i], k[(i + 1) % 4])));
    out
}

/// A good size for camera pyramids in this scene: a twentieth of its diagonal.
pub fn camera_size(bounds: Option<(V3, V3)>) -> f32 {
    bounds.map_or(0.5, |(lo, hi)| (math::len(math::sub(hi, lo)) / 20.0).clamp(1e-3, 1e4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Object, testing::grid};
    use weavecraft_splat_format::Cloud;

    fn one_red_splat() -> Scene {
        let mut c = Cloud::new(0);
        c.push([0.0; 3], [0.4; 3], [1.0, 0.0, 0.0, 0.0], 1.0, [1.8, -1.7, -1.7], &[]);
        Scene::from_cloud("red", c)
    }

    #[test]
    fn points_inside_a_polygon() {
        let l = [[0.0, 0.0], [10.0, 0.0], [10.0, 4.0], [4.0, 4.0], [4.0, 10.0], [0.0, 10.0]];
        assert!(in_polygon([2.0, 2.0], &l) && in_polygon([2.0, 8.0], &l) && in_polygon([8.0, 2.0], &l));
        assert!(!in_polygon([8.0, 8.0], &l), "the notch of an L is outside");
        assert!(!in_polygon([1.0, 1.0], &l[..2]), "two points enclose nothing");
    }

    #[test]
    fn centres_shrink_every_splat_and_rings_outline_each_one() {
        let scene = Scene::from_cloud("t", crate::scene::testing::grid(4));
        let eye = [0.0, 0.0, 10.0];
        let whole = build_splats(&scene, &ViewSettings::default(), eye, [1.0; 3]);
        let dots = build_splats(&scene, &ViewSettings { look: Look::Centres, ..ViewSettings::default() }, eye, [1.0; 3]);
        assert_eq!(whole.items.len(), dots.items.len());
        let biggest = |s: &Splats| s.items.iter().flat_map(|i| i.scale).fold(0.0f32, f32::max);
        assert!(biggest(&dots) < biggest(&whole), "a centre is smaller than its splat");
        let rings = ring_loops(&scene);
        assert_eq!(rings.len(), scene.splat_count());
        let (pos, ring) = (scene.objects[0].cloud.pos[0], &rings[0]);
        assert!(ring.iter().all(|p| math::len(math::sub(*p, pos)) > 0.0), "a ring lies around its centre");
    }

    #[test]
    fn tone_maps_hold_black_white_and_order() {
        for t in ToneMap::ALL {
            assert_eq!(t.apply([0.0; 3], 0.0), [0.0; 3]);
            assert!(t.apply([100.0; 3], 0.0)[0] <= 1.0);
            assert!(t.apply([0.3; 3], 1.0)[0] > t.apply([0.3; 3], -1.0)[0], "{t:?}: more exposure is brighter");
        }
        assert_eq!(ToneMap::Linear.apply([0.4, 2.0, 0.0], 0.0), [0.4, 1.0, 0.0]);
        assert!(ToneMap::Reinhard.apply([1.0; 3], 0.0)[0] < 0.6);
        assert!(ToneMap::Linear.apply([f32::NAN; 3], f32::NAN).iter().all(|v| v.is_finite()));
    }

    #[test]
    fn a_splat_draws_in_its_colour_and_the_sh_band_changes_it() {
        let scene = one_red_splat();
        let img = render(&scene, &ViewSettings::default(), &OrbitView::default(), 64, 64, [1.0, 1.0, 0.0]);
        let mid = img.get(32, 32);
        assert!(mid[0] > 0.7 && mid[1] < 0.2 && mid[2] < 0.2, "{mid:?}");
        assert!(img.get(1, 1)[0] < 0.2, "the background shows at the corner");
        // a splat with a strong band-1 term looks different from different sides; band 0 alone does not
        let mut c = Cloud::new(1);
        c.push([0.0; 3], [0.4; 3], [1.0, 0.0, 0.0, 0.0], 1.0, [0.0; 3], &[0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let scene = Scene::from_cloud("v", c);
        let from = |orbit: f32, degree: u8| {
            let s = ViewSettings { sh_degree: degree, ..ViewSettings::default() };
            let v = OrbitView { orbit, tilt: 0.0, ..OrbitView::default() };
            render(&scene, &s, &v, 32, 32, [0.0; 3]).get(16, 16)[0]
        };
        assert!((from(0.0, 0) - from(std::f32::consts::FRAC_PI_2, 0)).abs() < 0.01);
        assert!((from(0.0, 1) - from(std::f32::consts::FRAC_PI_2, 1)).abs() > 0.05);
    }

    #[test]
    fn selection_is_tinted_and_the_field_of_view_matters() {
        let mut scene = one_red_splat();
        scene.object_mut(0).unwrap().set(0, SELECTED, true);
        let plain = ViewSettings { show_selection: false, ..ViewSettings::default() };
        let shown = ViewSettings::default();
        let v = OrbitView::default();
        let a = render(&scene, &plain, &v, 64, 64, [0.0, 0.0, 1.0]).get(32, 32);
        let b = render(&scene, &shown, &v, 64, 64, [0.0, 0.0, 1.0]).get(32, 32);
        assert!(b[2] > a[2] + 0.2, "{a:?} {b:?}");
        let wide = ViewSettings { fov_deg: 120.0, ..ViewSettings::default() };
        let covered = |s: &ViewSettings| render(&one_red_splat(), s, &v, 64, 64, [0.0; 3]).px.iter().filter(|p| p[0] > 0.5).count();
        assert!(covered(&wide) < covered(&ViewSettings::default()));
    }

    #[test]
    fn big_scenes_are_thinned_but_the_selection_stays() {
        let mut scene = Scene::from_cloud("g", grid(12));
        scene.object_mut(0).unwrap().set(5, SELECTED, true);
        let s = ViewSettings { max_splats: 1000, ..ViewSettings::default() };
        let splats = build_splats(&scene, &s, [0.0, 0.0, -10.0], [1.0; 3]);
        assert!(splats.items.len() < 1000 && splats.items.len() > 500, "{}", splats.items.len());
        assert!(splats.items.iter().any(|sp| sp.pos == scene.objects[0].cloud.pos[5]));
        scene.object_mut(0).unwrap().set(6, crate::scene::HIDDEN, true);
        let all = build_splats(&scene, &ViewSettings::default(), [0.0; 3], [1.0; 3]);
        assert_eq!(all.items.len(), 1727);
        scene.objects.push(std::sync::Arc::new(Object { visible: false, ..Object::new("h", grid(3)) }));
        assert_eq!(build_splats(&scene, &ViewSettings::default(), [0.0; 3], [1.0; 3]).items.len(), 1727);
    }

    #[test]
    fn picking_finds_the_nearest_splat_under_the_pointer() {
        let mut c = Cloud::new(0);
        c.push([0.0, 0.0, 0.0], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 1.0, [0.0; 3], &[]);
        c.push([0.0, 0.0, 1.0], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 1.0, [0.0; 3], &[]);
        c.push([2.0, 0.0, 0.0], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 1.0, [0.0; 3], &[]);
        let scene = Scene::from_cloud("p", c);
        let s = ViewSettings::default();
        let v = OrbitView { orbit: 0.0, tilt: 0.0, distance: 5.0, ..OrbitView::default() };
        // looking along +Z from z = -5: both splats on the axis are under the centre; the nearer is z = 0
        let hit = pick(&scene, &s, &v, 200, 200, [100.0, 100.0]).unwrap();
        assert_eq!(hit.index, 0);
        let side = v.project(200, 200, [2.0, 0.0, 0.0]).unwrap().0;
        assert_eq!(pick(&scene, &s, &v, 200, 200, side).unwrap().index, 2);
        assert!(pick(&scene, &s, &v, 200, 200, [10.0, 10.0]).is_none());
        let mut hidden = scene.clone();
        hidden.object_mut(0).unwrap().set(0, crate::scene::HIDDEN, true);
        assert_eq!(pick(&hidden, &s, &v, 200, 200, [100.0, 100.0]).unwrap().index, 1);
    }

    #[test]
    fn overlays_lie_where_they_should() {
        let b = Some(([0.0, 1.0, 0.0], [10.0, 5.0, 10.0]));
        for (plane, axis) in [(GridPlane::Floor, 1), (GridPlane::Wall, 2), (GridPlane::Side, 0)] {
            let g = grid_segments(b, plane);
            assert!(g.len() > 10 && g.len() < 80, "{plane:?} {}", g.len());
            let level = b.map_or(0.0, |(lo, _)| lo[axis]);
            assert!(g.iter().all(|(p, q)| p[axis] == level && q[axis] == level), "{plane:?} lies in its plane");
        }
        assert!(grid_segments(None, GridPlane::Floor).len() > 4);
        let edges = bounds_segments([0.0; 3], [1.0, 2.0, 3.0]);
        assert_eq!(edges.len(), 12);
        assert!(edges.iter().all(|(p, q)| (0..3).filter(|k| p[*k] != q[*k]).count() == 1));
        let cam = CameraPose { name: "c".into(), pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0], fov_deg: 90.0 };
        let f = camera_segments(&cam, 2.0);
        assert_eq!(f.len(), 8);
        assert!(f[..4].iter().all(|(a, b)| *a == cam.pos && (b[2] - 5.0).abs() < 1e-5), "the frame is two ahead along +Z");
        assert!(camera_size(b) > 0.0);
    }

    #[test]
    fn framing_puts_the_scene_in_view() {
        let b = ([0.0, 0.0, 0.0], [10.0, 4.0, 6.0]);
        let v = frame(Some(b), 50.0);
        assert_eq!(v.target, [5.0, 2.0, 3.0]);
        let (px, _) = v.project(200, 200, b.1).unwrap();
        assert!(px[0] > 0.0 && px[0] < 200.0 && px[1] > 0.0 && px[1] < 200.0, "{px:?}");
    }

    #[test]
    fn settings_are_sanitised() {
        let s = ViewSettings { sh_degree: 9, exposure: f32::NAN, fov_deg: 1000.0, background: -3.0, max_splats: 0, ..ViewSettings::default() }.sanitized();
        assert_eq!((s.sh_degree, s.exposure, s.fov_deg, s.background, s.max_splats), (3, 0.0, 150.0, 0.0, 1000));
    }
}
