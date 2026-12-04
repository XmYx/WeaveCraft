use super::*;
use crate::pack::{f16_bits, f16_value, quantized};

/// One GPU device at a time in this test binary: several devices opened or dropped at once have
/// crashed vendor drivers on a busy machine.
pub(crate) fn turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|p| p.into_inner())
}

/// A renderer, or `None` (the test then has nothing to check) on a machine without a GPU.
fn renderer() -> Option<Renderer> {
    match Renderer::new() {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("no GPU for this test: {e}");
            None
        }
    }
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
    fn unit(&mut self) -> f32 {
        self.next() as f32 / (1u64 << 31) as f32
    }
}

fn cloud(n: usize, seed: u64) -> Vec<Gaussian> {
    let mut r = Lcg(seed);
    (0..n)
        .map(|_| Gaussian {
            pos: [r.unit() * 2.0 - 1.0, r.unit() * 2.0 - 1.0, r.unit() * 2.0 - 1.0],
            scale: [0.02 + 0.05 * r.unit(), 0.02 + 0.05 * r.unit(), 0.02 + 0.03 * r.unit()],
            rot: [r.unit() - 0.5, r.unit() - 0.5, r.unit() - 0.5, r.unit() - 0.5],
            color: [r.unit(), r.unit(), r.unit()],
            opacity: 0.3 + 0.7 * r.unit(),
        })
        .collect()
}

const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

#[test]
fn half_floats_round_trip() {
    for v in [0.0f32, 1.0, -2.5, 0.04, 1.0e-5, 65504.0, 3.0e-8] {
        let back = f16_value(f16_bits(v));
        assert!((back - v).abs() <= v.abs() * 1e-3 + 6e-8, "{v} -> {back}");
    }
    assert!(f16_value(f16_bits(1.0e6)).is_infinite());
    assert!(f16_value(f16_bits(f32::NAN)).is_nan());
    // rounds to nearest even: 1 + 2^-11 is halfway between 1 and the next half
    assert_eq!(f16_bits(1.0 + 2.0f32.powi(-11)), 0x3c00);
}

#[test]
fn packing_keeps_what_matters() {
    let g = Gaussian { pos: [1.5, -2.0, 0.25], scale: [0.04, 0.1, 0.002], rot: [0.9, 0.1, -0.3, 0.2], color: [0.2, 0.5, 1.0], opacity: 0.7 };
    let q = quantized(&g);
    assert_eq!(q.pos, g.pos);
    for k in 0..3 {
        assert!((q.scale[k] - g.scale[k]).abs() < g.scale[k] * 1e-3);
        assert!((q.color[k] - g.color[k]).abs() <= 0.5 / 255.0 + 1e-6);
    }
    assert!((q.opacity - 0.7).abs() < 1e-3);
}

#[test]
fn every_shader_parses_and_validates() {
    use wgpu::naga;
    let common = include_str!("shaders/common.wgsl");
    let sources = [
        format!("{common}\n{}", include_str!("shaders/project.wgsl")),
        format!("{common}\n{}", include_str!("shaders/draw.wgsl")),
        include_str!("shaders/accumulate.wgsl").to_string(),
        include_str!("shaders/sort.wgsl").to_string(),
        include_str!("shaders/scatter.wgsl").to_string(),
        include_str!("shaders/scan.wgsl").to_string(),
        include_str!("shaders/train.wgsl").to_string(),
    ];
    for src in &sources {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        // every capability: the device decides which it offers, and each pipeline is also built on a real
        // device by the GPU tests; this check is for types, layouts and uniformity
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
    }
}

#[test]
fn the_gpu_sort_is_stable_and_matches_the_cpu() {
    let _t = turn();
    let Some(r) = renderer() else { return };
    for n in [1usize, 7, 4096, 4097, 100_000] {
        let mut g = Lcg(n as u64);
        // few distinct keys, so stability is tested; some use every byte
        let keys: Vec<u32> = (0..n).map(|i| if i % 3 == 0 { g.next() % 50 } else { g.next() ^ (g.next() << 16) }).collect();
        let vals: Vec<u32> = (0..n as u32).collect();
        let (k, v) = gpu_sort(&r, &keys, &vals).unwrap();
        let mut want: Vec<(u32, u32)> = keys.iter().copied().zip(vals.iter().copied()).collect();
        want.sort_by_key(|p| p.0);
        let got: Vec<(u32, u32)> = k.into_iter().zip(v).collect();
        assert_eq!(got.len(), n);
        assert!(got == want, "n = {n}: first difference at {:?}", got.iter().zip(&want).position(|(a, b)| a != b));
    }
}

fn opts(w: u32, h: u32) -> RenderOptions {
    RenderOptions { width: w, height: h, ..RenderOptions::default() }
}

#[test]
fn one_splat_draws_a_round_blob_in_the_middle() {
    let _t = turn();
    let Some(mut r) = renderer() else { return };
    let s = [Gaussian { pos: [0.0; 3], scale: [0.2; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [1.0, 0.0, 0.0], opacity: 1.0 }];
    r.upload(&s).unwrap();
    let f = r.render(&View::orbit(IDENTITY, 64, 64, 3.0, 50.0), &opts(64, 64)).unwrap();
    let at = |x: usize, y: usize| f.px[y * 64 + x];
    assert!(at(32, 32)[0] > 0.9, "{:?}", at(32, 32));
    assert!(at(2, 2)[0] < 0.01);
    assert!((at(26, 32)[0] - at(37, 32)[0]).abs() < 0.02);
    assert!((at(32, 32)[3] - 1.0).abs() < 1e-3);
}

#[test]
fn stochastic_converges_to_the_sorted_image() {
    let _t = turn();
    let Some(mut r) = renderer() else { return };
    r.upload(&cloud(3000, 9)).unwrap();
    let view = View::orbit(IDENTITY, 96, 96, 3.5, 50.0);
    let sorted = r.render(&view, &opts(96, 96)).unwrap();
    let stoch = r.render(&view, &RenderOptions { mode: Mode::Stochastic, samples: 128, ..opts(96, 96) }).unwrap();
    assert_eq!(stoch.mode, Mode::Stochastic);
    let diff: f32 = sorted.px.iter().zip(&stoch.px).map(|(a, b)| (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>() / 3.0).sum::<f32>() / sorted.px.len() as f32;
    assert!(diff < 0.03, "mean difference {diff}");
}

#[test]
fn auto_mode_switches_on_motion_and_size() {
    assert_eq!(Mode::Auto.resolve(1000, false), Mode::Sorted);
    assert_eq!(Mode::Auto.resolve(1000, true), Mode::Stochastic);
    assert_eq!(Mode::Auto.resolve(AUTO_STOCHASTIC_ABOVE + 1, false), Mode::Stochastic);
    assert_eq!(Mode::Sorted.resolve(usize::MAX, true), Mode::Sorted);
}

#[test]
fn antialiasing_dims_sub_pixel_splats_only() {
    let _t = turn();
    let Some(mut r) = renderer() else { return };
    let tiny = Gaussian { pos: [0.0; 3], scale: [0.001; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [1.0; 3], opacity: 1.0 };
    let big = Gaussian { pos: [0.6, 0.0, 0.0], scale: [0.2; 3], ..tiny };
    r.upload(&[tiny, big]).unwrap();
    let view = View::orbit(IDENTITY, 64, 64, 3.0, 50.0);
    let plain = r.render(&view, &opts(64, 64)).unwrap();
    let aa = r.render(&view, &RenderOptions { antialias: true, ..opts(64, 64) }).unwrap();
    let centre = 32 * 64 + 32;
    assert!(aa.px[centre][0] < plain.px[centre][0] * 0.5, "{} {}", aa.px[centre][0], plain.px[centre][0]);
    let big_px = 32 * 64 + (32 + 13);
    assert!((aa.px[big_px][0] - plain.px[big_px][0]).abs() < 0.05);
}

#[test]
fn hostile_splats_and_sizes_do_not_crash() {
    let _t = turn();
    let Some(mut r) = renderer() else { return };
    let bad =
        Gaussian { pos: [f32::NAN, f32::INFINITY, -1e30], scale: [f32::NAN, 1e30, -5.0], rot: [0.0; 4], color: [f32::NAN, 9.0, -1.0], opacity: f32::INFINITY };
    let mut s = cloud(100, 3);
    s.extend([bad; 10]);
    r.upload(&s).unwrap();
    let view = View { m: [[f32::NAN; 3]; 3], ..View::orbit(IDENTITY, 32, 32, 3.0, 50.0) };
    assert!(r.render(&view, &opts(32, 32)).is_ok());
    assert_eq!(r.render(&view, &opts(0, 32)), Err(Error::BadSize));
    assert!(r.upload(&[]).is_ok());
    assert!(r.render(&View::orbit(IDENTITY, 16, 16, 3.0, 50.0), &opts(16, 16)).is_ok());
}

#[test]
fn a_lost_device_is_reported_not_crashed_on() {
    let _t = turn();
    let Some(mut r) = renderer() else { return };
    r.upload(&cloud(100, 1)).unwrap();
    r.gpu().device.destroy();
    let view = View::orbit(IDENTITY, 32, 32, 3.0, 50.0);
    let mut lost = false;
    for _ in 0..20 {
        let _ = r.gpu().device.poll(wgpu::PollType::Poll);
        if r.render(&view, &opts(32, 32)).is_err() {
            lost = true;
            break;
        }
    }
    assert!(lost, "rendering on a destroyed device should fail");
}

/// Tens of millions of splats on this machine's GPU (run with `--ignored`; needs a few GB of
/// GPU memory).
#[test]
#[ignore]
fn twenty_million_splats_render() {
    let _t = turn();
    let Some(mut r) = renderer() else { return };
    let n = 20_000_000.min(r.capacity());
    eprintln!("{} holds {} splats", r.adapter(), r.capacity());
    let s = cloud(n, 5);
    let t0 = Instant::now();
    r.upload(&s).unwrap();
    let up = t0.elapsed();
    let view = View::orbit(IDENTITY, 1280, 720, 3.5, 50.0);
    let _ = r.render(&view, &opts(1280, 720)).unwrap();
    let t1 = Instant::now();
    let f = r.render(&view, &opts(1280, 720)).unwrap();
    eprintln!("{n} splats: upload {up:?}, frame with readback {:?}", t1.elapsed());
    assert!(f.px.iter().any(|p| p[0] > 0.05));
}
