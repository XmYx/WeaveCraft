//! Stabilising and clean plates over live footage.
//!
//! `track.stabilise` follows the frame's tracks, keeps the intended camera move (smoothed, or
//! none when locked) and warps the shake out. `track.plate` aligns frames by their tracks,
//! keeps the unmasked pixels and builds a clean plate by per-pixel median; its `removed` output
//! paints the plate over the matte, which removes the object.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use nalgebra::Matrix3;
use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::image::{Gray, Rgba};
use weavecraft_vision::stabilise::{Model, clean_plate, fit, remove, warp};

use crate::vis::{image, matte, pixels, rgba};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

const MODELS: [&str; 3] = ["Position", "Position, rotation, scale", "Perspective"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.stabilise",
            "Stabilise",
            place(),
            "Removes camera shake using the frame's tracks: smooths the move (live, or both ways over the whole shot once it has played), or locks the shot to its first frame.",
            stabilise,
        )
        .i("in", K::Texture)
        .i("tracks", K::Track)
        .o("out", K::Texture)
        .c("model", "Follow", 1, &MODELS)
        .p("smooth", "Smoothing (frames)", 15.0, 0.0, 200.0)
        .p("lock", "Lock to first frame", 0.0, 0.0, 1.0)
        .p("shot", "Whole shot (frames, 0 = live)", 0.0, 0.0, 5000.0),
    );
    v.push(
        NodeDef::new(
            "track.plate",
            "Clean Plate",
            place(),
            "Builds a clean plate from the frames, leaving out what the matte covers, and paints it over the matte to remove the object.",
            plate,
        )
        .i("in", K::Texture)
        .i("tracks", K::Track)
        .i("matte", K::Texture)
        .o("plate", K::Texture)
        .o("removed", K::Texture)
        .c("model", "Follow", 2, &MODELS)
        .p("frames", "Frames kept", 30.0, 3.0, 240.0)
        .p("every", "Rebuild every (frames)", 10.0, 1.0, 240.0),
    );
}

fn model(v: f64) -> Model {
    match count(v, 2) {
        0 => Model::Translation,
        1 => Model::Similarity,
        _ => Model::Homography,
    }
}

/// The transform from this frame to the previous one, from shared track ids.
fn step(prev: &BTreeMap<u32, (f64, f64)>, cur: &[(u32, f64, f64, f32)], m: Model) -> Option<Matrix3<f64>> {
    let (mut src, mut dst) = (Vec::new(), Vec::new());
    for (id, x, y, s) in cur {
        if *s > 0.0
            && let Some(q) = prev.get(id)
        {
            src.push((*x, *y));
            dst.push(*q);
        }
    }
    let need = if m == Model::Homography { 8 } else { 3 };
    if src.len() < need {
        return None;
    }
    fit(m, &src, &dst, 2.0, 7)
}

struct Stab {
    prev: BTreeMap<u32, (f64, f64)>,
    /// This frame → first frame.
    path: Matrix3<f64>,
    smooth: Matrix3<f64>,
    key: Vec<f64>,
    /// With a whole shot: the frame in the shot, the path of each frame of the first pass, and
    /// the two-sided warps once the shot has played.
    frame: usize,
    recorded: Vec<Matrix3<f64>>,
    warps: Option<Vec<Matrix3<f64>>>,
}

fn stabilise(_: &Setup) -> Box<dyn Processor> {
    Box::new(Stab {
        prev: BTreeMap::new(),
        path: Matrix3::identity(),
        smooth: Matrix3::identity(),
        key: Vec::new(),
        frame: 0,
        recorded: Vec::new(),
        warps: None,
    })
}

impl Processor for Stab {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let (w, h) = (img.width as usize, img.height as usize);
        if self.key != p {
            self.key = p.to_vec();
            self.prev.clear();
            self.path = Matrix3::identity();
            self.smooth = Matrix3::identity();
            self.frame = 0;
            self.recorded.clear();
            self.warps = None;
        }
        let cur = input(i, 1).track().map(|t| pixels(t, w, h)).unwrap_or_default();
        if let Some(m) = step(&self.prev, &cur, model(pv(p, 0))) {
            self.path *= m;
        }
        self.prev = cur.iter().filter(|q| q.3 > 0.0).map(|q| (q.0, (q.1, q.2))).collect();
        // causal smoothing: an exponential average of the path, which a live shot can afford
        let n = pv(p, 1).max(0.0);
        let a = 1.0 / (1.0 + n);
        self.smooth = self.smooth * (1.0 - a) + self.path * a;
        let mut correction = if pv(p, 2) >= 0.5 { self.path } else { self.smooth.try_inverse().map_or(Matrix3::identity(), |inv| inv * self.path) };
        // a whole shot: the first pass records the path, then every frame is smoothed both ways
        let shot = count(pv(p, 3), 5000);
        if shot > 0 {
            let index = self.frame % shot;
            if self.warps.is_none() && self.recorded.len() == index {
                self.recorded.push(self.path);
                if index + 1 == shot {
                    let radius = if pv(p, 2) >= 0.5 { None } else { Some(n.round() as usize) };
                    self.warps = Some(weavecraft_vision::stabilise::stabilise(&self.recorded, radius));
                }
            }
            if let Some(m) = self.warps.as_ref().and_then(|w| w.get(index)) {
                correction = *m;
            }
            self.frame = self.frame.wrapping_add(1);
        }
        set(o, 0, Value::Texture(Arc::new(image(&warp(&rgba(img), &correction)))));
    }
}

/// A kept frame: its pixels, its transform to the first frame and its matte.
type Kept = (Arc<Rgba>, Matrix3<f64>, Option<Arc<Gray>>);

struct Plate {
    prev: BTreeMap<u32, (f64, f64)>,
    path: Matrix3<f64>,
    kept: VecDeque<Kept>,
    plate: Option<Arc<Rgba>>,
    since: usize,
    key: Vec<f64>,
}

fn plate(_: &Setup) -> Box<dyn Processor> {
    Box::new(Plate { prev: BTreeMap::new(), path: Matrix3::identity(), kept: VecDeque::new(), plate: None, since: 0, key: Vec::new() })
}

impl Processor for Plate {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let (w, h) = (img.width as usize, img.height as usize);
        if self.key != p || self.kept.front().is_some_and(|k| k.0.width != w || k.0.height != h) {
            self.key = p.to_vec();
            self.prev.clear();
            self.path = Matrix3::identity();
            self.kept.clear();
            self.plate = None;
        }
        let cur = input(i, 1).track().map(|t| pixels(t, w, h)).unwrap_or_default();
        if let Some(m) = step(&self.prev, &cur, model(pv(p, 0))) {
            self.path *= m;
        }
        self.prev = cur.iter().filter(|q| q.3 > 0.0).map(|q| (q.0, (q.1, q.2))).collect();
        let mask = input(i, 2).texture().filter(|m| m.width as usize == w && m.height as usize == h).map(|m| Arc::new(matte(m)));
        let frame = Arc::new(rgba(img));
        self.kept.push_back((frame.clone(), self.path, mask.clone()));
        while self.kept.len() > count(pv(p, 1), 240).max(3) {
            self.kept.pop_front();
        }
        self.since += 1;
        if self.plate.is_none() || self.since >= count(pv(p, 2), 240).max(1) {
            self.since = 0;
            let frames: Vec<&Rgba> = self.kept.iter().map(|k| k.0.as_ref()).collect();
            let to_ref: Vec<Matrix3<f64>> = self.kept.iter().map(|k| k.1).collect();
            let masks: Vec<Option<&Gray>> = self.kept.iter().map(|k| k.2.as_deref()).collect();
            self.plate = clean_plate(&frames, &to_ref, &masks).map(Arc::new);
        }
        let Some(pl) = &self.plate else { return };
        set(o, 0, Value::Texture(Arc::new(image(pl))));
        if let (Some(m), Some(inv)) = (&mask, self.path.try_inverse()) {
            set(o, 1, Value::Texture(Arc::new(image(&remove(&frame, pl, &inv, m)))));
        } else {
            set(o, 1, Value::Texture(img.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Image, TrackPoint, Tracks};

    fn bg(x: usize, y: usize) -> [f32; 4] {
        [((x * 7 + y * 3) % 17) as f32 / 17.0, 0.5, 0.2, 1.0]
    }

    /// The scene panned `f` pixels, a red box crossing, and grid tracks on the background.
    fn shot(f: usize) -> (Value, Value, Value) {
        let mut im = Image::new(48, 32);
        let mut mk = Image::filled(48, 32, [0.0, 0.0, 0.0, 1.0]);
        for y in 0..32 {
            for x in 0..48 {
                let boxed = (4 * f..4 * f + 6).contains(&x) && (10..20).contains(&y);
                im.px[y * 48 + x] = if boxed { [1.0, 0.0, 0.0, 1.0] } else { bg(x + f, y) };
                if boxed {
                    mk.px[y * 48 + x] = [1.0, 1.0, 1.0, 1.0];
                }
            }
        }
        let points = (0..12).map(|k| {
            let (x, y) = (4.0 + (k % 4) as f32 * 12.0 - f as f32, 4.0 + (k / 4) as f32 * 12.0);
            TrackPoint { id: k, x: (x + 0.5) / 48.0, y: (y + 0.5) / 32.0, score: 1.0 }
        });
        (Value::Texture(Arc::new(im)), Value::Track(Arc::new(Tracks { points: points.collect() })), Value::Texture(Arc::new(mk)))
    }

    #[test]
    fn locking_holds_the_first_frame_and_the_plate_removes_the_box() {
        let s = Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 };
        let mut st = stabilise(&s);
        let sp = [0.0, 0.0, 1.0];
        let mut so = vec![Value::None];
        let mut pl = plate(&s);
        let pp = crate::def("track.plate").unwrap().resolve(&Default::default());
        let mut po = vec![Value::None, Value::None];
        for f in 0..6 {
            let (im, tr, mk) = shot(f);
            st.process(&Cx::at(0.0, 0.03, 0), &sp, &[&im, &tr], &mut so);
            pl.process(&Cx::at(0.0, 0.03, 0), &pp, &[&im, &tr, &mk], &mut po);
        }
        // locked: frame 5 is moved back 5 px, so pixel (30, 5) shows the background at 30
        let out = so[0].texture().unwrap();
        let px = out.px[5 * 48 + 30];
        assert!((px[0] - bg(30, 5)[0]).abs() < 1e-4, "{px:?}");
        // the box in frame 5 (x 20..26) is painted over with the background behind it
        let removed = po[1].texture().unwrap();
        assert!((removed.px[15 * 48 + 22][0] - bg(27, 15)[0]).abs() < 1e-4, "{:?}", removed.px[15 * 48 + 22]);
    }

    #[test]
    fn a_whole_shot_is_smoothed_both_ways_so_a_steady_pan_is_kept_without_lag() {
        let s = Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 };
        // smoothing over 2 frames, translation, a 6-frame shot
        let sp = [0.0, 2.0, 0.0, 6.0];
        let mut live = stabilise(&s);
        let mut whole = stabilise(&s);
        let (mut lo, mut wo) = (vec![Value::None], vec![Value::None]);
        for f in (0..6).chain(0..4) {
            let (im, tr, _) = shot(f);
            live.process(&Cx::at(0.0, 0.03, 0), &[0.0, 2.0, 0.0, 0.0], &[&im, &tr], &mut lo);
            whole.process(&Cx::at(0.0, 0.03, 0), &sp, &[&im, &tr], &mut wo);
        }
        // the second pass's frame 3 sits in the middle of a straight pan: no correction at all
        let (input, _, _) = shot(3);
        let (a, b) = (input.texture().unwrap(), wo[0].texture().unwrap());
        let off: f32 = (8..24).flat_map(|y| (8..40).map(move |x| y * 48 + x)).map(|k| (a.px[k][0] - b.px[k][0]).abs()).sum();
        assert!(off < 1e-2, "{off}");
        // while live smoothing lags behind the pan
        let l = lo[0].texture().unwrap();
        let lag: f32 = (8..24).flat_map(|y| (8..40).map(move |x| y * 48 + x)).map(|k| (a.px[k][0] - l.px[k][0]).abs()).sum();
        assert!(lag > off + 1.0, "{lag}");
    }
}
