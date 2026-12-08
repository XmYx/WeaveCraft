use super::*;
use crate::device::processor;
use crate::testutil::{keys, write_zeros};

/// The published checkpoint's tensor names and shapes (from its safetensors header).
const KEYS: &str = include_str!("keys.txt");

fn load(path: &std::path::Path) -> Result<FlowNet, String> {
    fill_skipping(FlowNet::new(&processor()), path, &REMAP, &SKIP)
}

#[test]
fn the_network_names_every_weight_as_the_checkpoint_does() {
    let all = keys(KEYS);
    assert_eq!(all.len(), 155);
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.safetensors");
    write_zeros(&good, &all);
    assert!(load(&good).is_ok(), "{:?}", load(&good).err());

    // One weight short: refused, never half-filled.
    let short = dir.path().join("short.safetensors");
    let weights: Vec<_> = all.iter().filter(|(k, _)| !k.ends_with("num_batches_tracked")).cloned().collect();
    write_zeros(&short, &weights[1..]);
    assert!(load(&short).is_err());

    // Only the training counters may be left over: anything else unexpected is refused.
    let extra = dir.path().join("extra.safetensors");
    let mut more = all.clone();
    more.push(("refine_s8.conv9.weight".into(), vec![4]));
    write_zeros(&extra, &more);
    assert!(load(&extra).is_err());

    // Without the renaming, the numbered sequential layers do not fit.
    assert!(fill_skipping(FlowNet::new(&processor()), &good, &[], &SKIP).is_err());

    let junk = dir.path().join("junk.safetensors");
    std::fs::write(&junk, b"\xff\xff\xff\xff\xff\xff\xff\x7fgarbage").unwrap();
    assert!(load(&junk).is_err());
}

#[test]
fn input_sizes_are_stride_multiples_within_bounds() {
    for (w, h) in [(1920u32, 1080u32), (120, 90), (1, 1), (4096, 16), (768, 432)] {
        let (iw, ih) = input_size(w, h);
        assert!(iw % 16 == 0 && ih % 16 == 0, "{w}×{h}");
        assert!((MIN_SIDE..=MAX_SIDE).contains(&iw) && (MIN_SIDE..=MAX_SIDE).contains(&ih), "{w}×{h} → {iw}×{ih}");
    }
    // a wide frame stays wide
    let (iw, ih) = input_size(1920, 1080);
    assert!(iw > ih);
}

#[test]
fn hostile_model_output_becomes_no_motion() {
    let (u, v) = fields(&[f32::NAN, 1e9, 2.0, f32::INFINITY, -3.0, 1.0], 3, 1, 2.0, 1.0).unwrap();
    assert_eq!(u.values, vec![0.0, 0.0, 4.0]);
    assert_eq!(v.values, vec![0.0, -3.0, 1.0]);
    assert!(fields(&[0.0; 5], 3, 1, 1.0, 1.0).is_err());
}

#[test]
fn a_frame_pair_runs_end_to_end_on_placeholder_weights() {
    let dev = processor();
    let mut model = Motion { net: FlowNet::new(&dev), device: dev, place: "processor" };
    let p = Arc::new(Picture::new(120, 90, vec![[0.5, 0.4, 0.3, 1.0]; 120 * 90]).unwrap());
    let request = Request::new().with(Input::Picture(p.clone())).unwrap().with(Input::Picture(p.clone())).unwrap();
    let out = model.run(&request, &RunCx::detached()).unwrap();
    let Output::Many(parts) = out else { panic!("two fields") };
    assert_eq!(parts.len(), 2);
    for part in &parts {
        let f = part.field().unwrap();
        assert!(f.values.iter().all(|v| v.is_finite()));
    }
    // one frame, or two of different sizes, is refused
    let one = Request::new().with(Input::Picture(p.clone())).unwrap();
    assert!(model.run(&one, &RunCx::detached()).is_err());
    let small = Arc::new(Picture::new(60, 45, vec![[0.5; 4]; 60 * 45]).unwrap());
    let odd = Request::new().with(Input::Picture(p)).unwrap().with(Input::Picture(small)).unwrap();
    assert!(model.run(&odd, &RunCx::detached()).is_err());
}

/// A textured colour picture (value noise at two scales), its content moved by `(dx, dy)`.
pub(crate) fn textured(w: u32, h: u32, dx: f32, dy: f32) -> Picture {
    let hash = |x: i64, y: i64, c: i64| {
        let mut v = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ c.wrapping_mul(83_492_791)) as u64;
        v ^= v >> 13;
        v = v.wrapping_mul(0x5bd1_e995);
        v ^= v >> 15;
        (v % 1000) as f32 / 1000.0
    };
    let noise = |x: f32, y: f32, cell: f32, c: i64| {
        let (fx, fy) = (x / cell, y / cell);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let top = hash(x0, y0, c) * (1.0 - tx) + hash(x0 + 1, y0, c) * tx;
        let bottom = hash(x0, y0 + 1, c) * (1.0 - tx) + hash(x0 + 1, y0 + 1, c) * tx;
        top * (1.0 - ty) + bottom * ty
    };
    let mut rgba = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = (x as f32 - dx, y as f32 - dy);
            let px = [0, 1, 2].map(|c| 0.6 * noise(sx, sy, 12.0, c) + 0.4 * noise(sx, sy, 4.0, c + 3));
            rgba.push([px[0], px[1], px[2], 1.0]);
        }
    }
    Picture::new(w, h, rgba).unwrap()
}

/// The mean of a field away from its borders (a shifted picture shows new content at the edge).
fn inner_mean(f: &Field) -> f32 {
    let (w, h) = (f.width as usize, f.height as usize);
    let (mx, my) = (w / 5, h / 5);
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in my..h - my {
        for x in mx..w - mx {
            sum += f.values[y * w + x];
            n += 1.0;
        }
    }
    sum / n
}

/// The published weights, when `WEAVECRAFT_FLOW_WEIGHTS` names them (weights are never in the
/// repository, so without it this check has nothing to run on).
#[test]
fn the_published_weights_see_a_shift_as_that_shift() {
    let Some(path) = std::env::var_os("WEAVECRAFT_FLOW_WEIGHTS") else {
        eprintln!("skipped: set WEAVECRAFT_FLOW_WEIGHTS to the AI Motion weights");
        return;
    };
    let dev = processor();
    let net = load(std::path::Path::new(&path)).unwrap();
    let model = Motion { net, device: dev, place: "processor" };
    let a = textured(256, 192, 0.0, 0.0);
    for (dx, dy) in [(6.0f32, -4.0f32), (-11.0, 3.0), (0.0, 0.0)] {
        let b = textured(256, 192, dx, dy);
        let (u, v) = model.infer(&a, &b, &RunCx::detached()).unwrap();
        let (mu, mv) = (inner_mean(&u), inner_mean(&v));
        eprintln!("shift ({dx}, {dy}): mean flow ({mu:.3}, {mv:.3})");
        assert!((mu - dx).abs() < 0.5 && (mv - dy).abs() < 0.5, "shift ({dx}, {dy}) seen as ({mu}, {mv})");
    }
}
