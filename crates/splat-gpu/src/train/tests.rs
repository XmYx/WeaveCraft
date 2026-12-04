use super::*;
use crate::train::model::TILE;

fn turn() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::turn()
}

fn camera(angle: f32, w: u32, h: u32) -> TrainCamera {
    let eye = [3.0 * angle.sin(), -0.4, -3.0 * angle.cos()];
    TrainCamera::look_at(eye, [0.0; 3], [0.0, -1.0, 0.0], w, h, 50.0)
}

/// A few splats away from tile edges and the alpha clamp, so the loss is smooth around them.
fn scene() -> Vec<f32> {
    let mut p = Vec::new();
    p.extend_from_slice(&splat_params([0.0, 0.0, 0.0], [0.8, 0.3, 0.2], 0.25, 0.6));
    p.extend_from_slice(&splat_params([0.3, 0.2, 0.3], [0.2, 0.7, 0.4], 0.18, 0.5));
    p.extend_from_slice(&splat_params([-0.35, -0.1, -0.2], [0.3, 0.3, 0.9], 0.2, 0.45));
    // stretch and turn the first so rotation and anisotropy are exercised
    p[3] += 0.4;
    p[5] -= 0.3;
    p[6..10].copy_from_slice(&[0.9, 0.2, -0.3, 0.1]);
    p
}

/// A loss that is a fixed weighting of the image, so its gradient is easy to state.
fn weighted(img: &[[f32; 3]]) -> f32 {
    img.iter().enumerate().map(|(i, c)| c[0] * ((i % 7) as f32 * 0.1) + c[1] * ((i % 5) as f32 * 0.2) - c[2] * ((i % 3) as f32 * 0.15)).sum()
}

fn weights(n: usize) -> Vec<[f32; 3]> {
    (0..n).map(|i| [(i % 7) as f32 * 0.1, (i % 5) as f32 * 0.2, -((i % 3) as f32) * 0.15]).collect()
}

#[test]
fn gradients_match_finite_differences() {
    // one 16-pixel tile, so a nudge cannot move a splat across a tile edge (a step in the loss
    // that finite differences would read as a slope)
    let cam = TrainCamera { fx: 20.0, fy: 20.0, ..camera(0.3, 16, 16) };
    let bg = [0.1, 0.2, 0.3];
    let far = 20.0;
    let p = scene();
    let fwd = cpu::forward(&p, &cam, bg, far);
    let back = cpu::backward(&p, &cam, bg, &fwd, &weights(fwd.color.len()));
    let eps = 1e-3f32;
    let mut checked = 0;
    for k in 0..p.len() {
        let mut a = p.clone();
        let mut b = p.clone();
        a[k] += eps;
        b[k] -= eps;
        let la = weighted(&cpu::forward(&a, &cam, bg, far).color);
        let lb = weighted(&cpu::forward(&b, &cam, bg, far).color);
        let numeric = (la - lb) / (2.0 * eps);
        let analytic = back.params[k];
        let tol = 0.05 * numeric.abs().max(analytic.abs()) + 0.02;
        assert!((numeric - analytic).abs() <= tol, "parameter {k} (splat {}, field {}): numeric {numeric}, analytic {analytic}", k / STRIDE, k % STRIDE);
        checked += 1;
    }
    assert_eq!(checked, 3 * STRIDE);
    // the background's gradient is the light left over
    for ch in 0..3 {
        let mut b2 = bg;
        b2[ch] += eps;
        let mut b3 = bg;
        b3[ch] -= eps;
        let numeric = (weighted(&cpu::forward(&p, &cam, b2, far).color) - weighted(&cpu::forward(&p, &cam, b3, far).color)) / (2.0 * eps);
        assert!((numeric - back.background[ch]).abs() < 0.02 * numeric.abs().max(1.0), "background {ch}: {numeric} vs {}", back.background[ch]);
    }
}

#[test]
fn tile_lists_are_front_to_back_and_cover_each_splat() {
    let cam = camera(0.0, 64, 48);
    let p = scene();
    let fwd = cpu::forward(&p, &cam, [0.0; 3], 20.0);
    let (tx, _) = cam.tiles();
    for (t, list) in fwd.lists.iter().enumerate() {
        let depths: Vec<f32> = list.iter().filter_map(|&i| fwd.proj[i as usize].as_ref().map(|(p, _)| p.depth)).collect();
        assert!(depths.windows(2).all(|w| w[0] <= w[1] + 1e-3), "tile {t}: {depths:?}");
    }
    // the centre splat's tile has it
    let (pj, _) = fwd.proj[0].as_ref().unwrap();
    let t = (pj.mean[1] as u32 / TILE) * tx + pj.mean[0] as u32 / TILE;
    assert!(fwd.lists[t as usize].contains(&0));
}

/// Pictures of `truth` from a ring of cameras.
fn views(truth: &[f32], n: usize, w: u32, h: u32) -> Vec<TrainImage> {
    (0..n)
        .map(|k| {
            let cam = camera(k as f32 * std::f32::consts::TAU / n as f32, w, h);
            let img = cpu::forward(truth, &cam, [0.0; 3], 20.0).color;
            let rgba: Vec<u8> =
                img.iter().flat_map(|c| [c[0], c[1], c[2]].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).into_iter().chain([255])).collect();
            TrainImage::from_rgba8(cam, &rgba).unwrap()
        })
        .collect()
}

#[test]
fn cpu_training_lowers_the_loss() {
    let truth = scene();
    let images = views(&truth, 6, 40, 32);
    let init = init_random(40, [0.0; 3], 0.6, 3);
    let opts = TrainOptions { iterations: 240, cpu: true, densify_from: 60, densify_every: 60, densify_until: 200, budget: 200, ..TrainOptions::default() };
    let mut t = Trainer::new(images, init, opts, Control::new(200, Strategy::Adaptive)).unwrap();
    assert!(!t.on_gpu());
    let mut first = 0.0;
    let mut last = Vec::new();
    while !t.done() {
        let p = t.step().unwrap();
        if p.iteration <= 6 {
            first += p.loss / 6.0;
        }
        if p.iteration > 234 {
            last.push(p.loss);
        }
    }
    let end = last.iter().sum::<f32>() / last.len().max(1) as f32;
    assert!(end < first * 0.6, "loss went from {first} to {end}");
    assert!(t.count() <= 200);
}

#[test]
fn the_budget_and_strategy_can_change_while_training() {
    let truth = scene();
    let images = views(&truth, 4, 32, 24);
    let init = init_random(30, [0.0; 3], 0.6, 5);
    let control = Control::new(1000, Strategy::Relocate);
    let opts = TrainOptions { iterations: 60, cpu: true, densify_from: 10, densify_every: 10, densify_until: 60, ..TrainOptions::default() };
    let mut t = Trainer::new(images, init, opts, control.clone()).unwrap();
    for _ in 0..20 {
        t.step().unwrap();
    }
    let grown = t.count();
    assert!(grown > 30, "relocation grows toward the budget: {grown}");
    control.set_budget(grown);
    control.set_strategy(Strategy::Adaptive);
    while !t.done() {
        t.step().unwrap();
    }
    assert!(t.count() <= grown, "{} > {grown}", t.count());
    control.stop();
    assert!(t.done());
}

#[test]
fn relocation_moves_faint_splats_and_keeps_opacity() {
    let mut s = State { params: scene(), m: vec![0.0; 3 * STRIDE], v: vec![0.0; 3 * STRIDE], stats: vec![0.0; 6] };
    s.params[2 * STRIDE + P_OPACITY] = logit(0.001);
    let before: Vec<f32> = (0..2).map(|i| sigmoid(s.params[i * STRIDE + P_OPACITY])).collect();
    let (moved, added) = densify::relocate(&mut s, 3, 0.0, 0.005, &mut Rng(1));
    assert_eq!((moved, added), (1, 0));
    let after: Vec<f32> = (0..3).map(|i| sigmoid(s.params[i * STRIDE + P_OPACITY])).collect();
    assert!(after[2] > 0.1, "{after:?}");
    // the source and its copy together cover what the source covered: 1 - (1 - o')² = o
    let src = (0..2).find(|&i| (after[i] - before[i]).abs() > 1e-4).unwrap();
    assert!((after[src] - after[2]).abs() < 1e-3);
    assert!((1.0 - (1.0 - after[src]).powi(2) - before[src]).abs() < 0.01, "{before:?} {after:?}");
}

#[test]
fn hostile_training_input_is_refused() {
    let cam = camera(0.0, 8, 8);
    assert!(TrainImage::from_rgba8(cam, &[0; 10]).is_err());
    assert!(TrainImage::from_rgba8(TrainCamera { fx: f32::NAN, ..cam }, &[0; 256]).is_err());
    let img = TrainImage::from_rgba8(cam, &[0; 256]).unwrap();
    assert!(Trainer::new(vec![], init_random(4, [0.0; 3], 1.0, 1), TrainOptions { cpu: true, ..TrainOptions::default() }, Control::default()).is_err());
    assert!(Trainer::new(vec![img.clone()], vec![1.0; 5], TrainOptions { cpu: true, ..TrainOptions::default() }, Control::default()).is_err());
    let mut bad = init_random(4, [0.0; 3], 1.0, 1);
    bad[0] = f32::NAN;
    bad[20] = f32::INFINITY;
    let mut t = Trainer::new(vec![img], bad, TrainOptions { iterations: 5, cpu: true, ..TrainOptions::default() }, Control::default()).unwrap();
    while !t.done() {
        t.step().unwrap();
    }
}

#[test]
fn a_job_publishes_previews_and_stops() {
    let truth = scene();
    let job =
        TrainJob::start(views(&truth, 3, 24, 16), init_random(20, [0.0; 3], 0.5, 2), TrainOptions { iterations: 30, cpu: true, ..TrainOptions::default() }, 10);
    for _ in 0..400 {
        if job.state().finished {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let st = job.state();
    assert!(st.finished && st.error.is_none(), "{st:?}");
    assert_eq!(st.progress.iteration, 30);
    assert!(st.splats.is_some_and(|s| !s.is_empty()) && st.version >= 2);
}

/// The GPU trainer computes the CPU reference's gradients (read from Adam's first moment after
/// one step: m = (1 - β₁) g).
#[test]
fn gpu_training_gradients_match_the_cpu() {
    let _t = turn();
    let truth = scene();
    let images = views(&truth, 1, 48, 40);
    let mut init = scene();
    for (k, v) in init.iter_mut().enumerate() {
        *v += 0.05 * ((k * 37 % 11) as f32 / 11.0 - 0.5);
    }
    let opts = TrainOptions { iterations: 1, densify_from: 1000, ..TrainOptions::default() };
    let Ok(mut gpu) = Trainer::new(images.clone(), init.clone(), opts, Control::default()) else { return };
    if !gpu.on_gpu() {
        // a machine with a GPU must train on it: a silent CPU fallback would hide a broken shader
        assert!(crate::Renderer::new().is_err(), "a GPU is present but training fell back to the CPU");
        eprintln!("no GPU: only the CPU trainer was checked");
        return;
    }
    let mut cpu = Trainer::new(images, init, TrainOptions { cpu: true, ..opts }, Control::default()).unwrap();
    let lg = gpu.step().unwrap().loss;
    let lc = cpu.step().unwrap().loss;
    assert!((lg - lc).abs() < 1e-3 + lc * 0.01, "loss {lg} vs {lc}");
    let (mg, mc) = (gpu.first_moments().unwrap(), cpu.first_moments().unwrap());
    assert_eq!(mg.len(), mc.len());
    let scale = mc.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9);
    for (k, (a, b)) in mg.iter().zip(&mc).enumerate() {
        assert!((a - b).abs() <= 0.02 * scale + 0.05 * b.abs(), "parameter {k}: gpu {a}, cpu {b}");
    }
}

#[test]
fn gpu_training_runs_with_every_control_on() {
    let _t = turn();
    let truth = scene();
    let images = views(&truth, 4, 64, 48);
    let opts = TrainOptions {
        iterations: 150,
        background: Background::Sky,
        exposure: true,
        vignette: true,
        strategy: Strategy::Relocate,
        densify_from: 50,
        densify_every: 50,
        budget: 400,
        ..TrainOptions::default()
    };
    let Ok(mut t) = Trainer::new(images, init_random(100, [0.0; 3], 0.6, 9), opts, Control::new(400, Strategy::Relocate)) else { return };
    if !t.on_gpu() {
        assert!(crate::Renderer::new().is_err(), "a GPU is present but training fell back to the CPU");
        return;
    }
    let mut first = 0.0;
    let mut end = 0.0;
    while !t.done() {
        let p = t.step().unwrap();
        if p.iteration <= 4 {
            first += p.loss / 4.0;
        }
        if p.iteration > 146 {
            end += p.loss / 4.0;
        }
    }
    assert!(end < first, "{first} -> {end}");
    assert!(t.count() > 100 && t.count() <= 400);
    assert!(t.extras().unwrap().iter().all(|v| v.is_finite()));
}
