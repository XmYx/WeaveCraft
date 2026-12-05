//! `weavecraft-cli splat-train <folder or movie> …`: poses a folder of photos (or a movie's frames) with
//! structure from motion and trains splats on them, printing progress as JSON lines.

use std::path::Path;

use serde_json::json;
use weavecraft_capture::{alignment, load_folder, solve, start_training};
use weavecraft_sfm::{Preset, Stage};
use weavecraft_splat_gpu::train::{Background, Strategy, TrainOptions, cpu};

/// The most training iterations one run may ask for.
const MAX_ITERATIONS: u32 = 1_000_000;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn number<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> Result<T, String> {
    match flag(args, name) {
        Some(v) => v.parse().map_err(|_| format!("{name}: not a number: {v}")),
        None => Ok(default),
    }
}

/// The training settings the flags ask for.
pub fn options(args: &[String]) -> Result<TrainOptions, String> {
    let iterations: u32 = number(args, "--iterations", 7000)?;
    if iterations == 0 || iterations > MAX_ITERATIONS {
        return Err(format!("--iterations must be 1..={MAX_ITERATIONS}"));
    }
    let strategy = match flag(args, "--strategy").as_deref() {
        None | Some("adaptive") => Strategy::Adaptive,
        Some("relocate") => Strategy::Relocate,
        Some(s) => return Err(format!("--strategy: adaptive or relocate, not {s}")),
    };
    let background = match flag(args, "--background").as_deref() {
        None | Some("black") => Background::Fixed([0.0; 3]),
        Some("white") => Background::Fixed([1.0; 3]),
        Some("learned") => Background::Learned,
        Some("sky") => Background::Sky,
        Some(s) => return Err(format!("--background: black, white, learned or sky, not {s}")),
    };
    Ok(TrainOptions {
        iterations,
        strategy,
        budget: number(args, "--budget", 1_000_000usize)?.clamp(1, weavecraft_splat_gpu::train::MAX_TRAIN_SPLATS),
        background,
        exposure: has(args, "--exposure"),
        vignette: has(args, "--vignette"),
        densify_until: iterations.saturating_mul(2) / 3,
        cpu: has(args, "--cpu"),
        ..TrainOptions::default()
    })
}

fn preset(args: &[String]) -> Result<Preset, String> {
    match flag(args, "--preset").as_deref() {
        None | Some("balanced") => Ok(Preset::Balanced),
        Some("fast") => Ok(Preset::Fast),
        Some("accurate") => Ok(Preset::Accurate),
        Some(s) => Err(format!("--preset: fast, balanced or accurate, not {s}")),
    }
}

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Features => "features",
        Stage::Matching => "matching",
        Stage::Solving => "solving",
        Stage::Done => "done",
    }
}

/// Runs the command: `args` starts after `splat-train`.
pub fn train(args: &[String]) -> Result<(), String> {
    let dir = args.first().ok_or("splat-train <folder or movie> [--video] [--preset fast|balanced|accurate] [--iterations N] ...")?;
    let opts = options(args)?;
    let preset = preset(args)?;
    let max_side: u32 = number(args, "--max-side", 1600)?;
    // a movie file gives frames spread over its length; they are one moving camera's
    let (path, side) = (Path::new(dir), max_side.clamp(64, 4096));
    let movie = path.is_file();
    let photos = if movie {
        let m = weavecraft_nodes::movie::Movie::open(path)?;
        weavecraft_capture::movie_photos(dir, m.frames, side, |k| m.frame(k).map(|i| (i.width, i.height, i.to_rgba8()))).map_err(|e| e.to_string())?
    } else {
        load_folder(path, side).map_err(|e| e.to_string())?
    };
    println!("{}", json!({"stage": "loaded", "photos": photos.len()}));
    let posed = solve(&photos, preset, movie || has(args, "--video"), &mut |p| {
        println!("{}", json!({"stage": stage_name(p.stage), "done": p.done, "total": p.total}));
        true
    })
    .map_err(|e| e.to_string())?;
    println!("{}", json!({"stage": "posed", "posed": posed.images.len(), "dropped": posed.dropped, "points": posed.points.len(), "rms_px": posed.rms}));
    let every = (opts.iterations / 20).max(1);
    let job = start_training(&posed, opts, every);
    let mut last = 0;
    loop {
        let st = job.state();
        if st.progress.iteration != last || st.finished {
            last = st.progress.iteration;
            let p = st.progress;
            println!("{}", json!({"stage": "training", "iteration": p.iteration, "of": p.iterations, "loss": p.loss, "splats": p.splats, "gpu": p.on_gpu}));
        }
        if let Some(e) = st.error {
            return Err(e);
        }
        if st.finished {
            let splats = st.splats.map(|s| s.len()).unwrap_or(0);
            let al = alignment(&posed.images.iter().map(|i| i.camera).collect::<Vec<_>>());
            println!("{}", json!({"stage": "trained", "splats": splats, "scale": al.scale}));
            // keep the result: upright, centred and scaled, in the format the file name asks for
            if let Some(out) = flag(args, "--out") {
                let aligned = weavecraft_capture::align(&job.state().splats.map(|s| s.to_vec()).unwrap_or_default(), &al);
                let (format, count) = weavecraft_capture::save(&aligned, Path::new(&out))?;
                println!("{}", json!({"stage": "saved", "file": out, "format": format, "splats": count}));
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // a check picture: the first photo's view of the result, next to the photo
    if let (Some(png), Some(img)) = (flag(args, "--png"), posed.images.first()) {
        let params: Vec<f32> = job
            .state()
            .splats
            .map(|s| {
                s.iter()
                    .flat_map(|g| {
                        let mut p = weavecraft_splat_gpu::train::splat_params(g.pos, g.color, 1.0, g.opacity.clamp(1e-4, 1.0 - 1e-4));
                        for k in 0..3 {
                            p[3 + k] = g.scale[k].max(1e-12).ln();
                        }
                        p[6..10].copy_from_slice(&g.rot);
                        p
                    })
                    .collect()
            })
            .unwrap_or_default();
        let fwd = cpu::forward(&params, &img.camera, [0.0; 3], 1.0e4);
        let (w, h) = (img.camera.width, img.camera.height);
        let mut rgba = Vec::with_capacity((w * h * 8) as usize);
        for y in 0..h as usize {
            for x in 0..(w as usize * 2) {
                let i = y * w as usize + x % w as usize;
                let c = if x < w as usize { fwd.color.get(i).copied().unwrap_or([0.0; 3]) } else { img.at(i).0 };
                rgba.extend(c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
                rgba.push(255);
            }
        }
        let image = craft_image_codecs::Image::from_u8(w * 2, h, craft_image_codecs::ChannelLayout::Rgba, rgba).map_err(|e| e.to_string())?;
        let bytes =
            craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).map_err(|e| e.to_string())?;
        std::fs::write(&png, bytes).map_err(|e| format!("{png}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_become_training_options() {
        let o = options(&args(&["dir", "--iterations", "300", "--strategy", "relocate", "--background", "sky", "--exposure", "--budget", "5000"])).unwrap();
        assert_eq!((o.iterations, o.strategy, o.background, o.exposure, o.vignette, o.budget), (300, Strategy::Relocate, Background::Sky, true, false, 5000));
        assert!(options(&args(&["dir", "--iterations", "0"])).is_err());
        assert!(options(&args(&["dir", "--strategy", "random"])).is_err());
        assert!(preset(&args(&["dir", "--preset", "slow"])).is_err());
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        assert!(train(&args(&["/no/such/capture", "--iterations", "1"])).is_err());
        assert!(train(&args(&[])).is_err());
    }
}
