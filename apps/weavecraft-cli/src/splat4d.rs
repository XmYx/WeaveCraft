//! `weavecraft-cli splat4d …`: inspect, render, edit, simplify and listen to 4D splat clips
//! (`.4dgs`).

use std::path::Path;

use serde_json::json;
use weavecraft_splat_gpu::{Gaussian, Mode, RenderOptions, View};
use weavecraft_splat4d::{
    Clip, ClipId, ClipLibrary, EditList, EditOp, PlayMode, Playback, Render, SaveOptions, Selection, SimplifyOptions, TimeRange, Timeline, TimelineEntry, Trim,
    export_4dgs, load_4dgs, save_4dgs, similarity_over_time, simplify,
};

/// The largest `.4dgs` file read.
const MAX_CLIP_BYTES: u64 = 2 << 30;

const USAGE: &str = "splat4d info <clip.4dgs>
splat4d render <clip.4dgs> --png out.png [--time T] [--width W] [--height H] [--orbit DEG]
splat4d edit <clip.4dgs> --out out.4dgs [--trim A B] [--speed S] [--reverse] [--delete-box X0 Y0 Z0 X1 Y1 Z1 --at T [--from A --to B]]
splat4d simplify <clip.4dgs> --out out.4dgs [--ratio R] [--section S]
splat4d mix <clip.4dgs> --wav out.wav [--seconds S]";

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn flags(args: &[String], name: &str, n: usize) -> Result<Option<Vec<f64>>, String> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    let vals: Option<Vec<f64>> = (1..=n).map(|k| args.get(i + k).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite())).collect();
    vals.map(Some).ok_or(format!("{name} needs {n} numbers"))
}

fn number(args: &[String], name: &str, default: f64) -> Result<f64, String> {
    match flag(args, name) {
        Some(v) => v.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or(format!("{name}: not a number: {v}")),
        None => Ok(default),
    }
}

/// Reads a clip.
pub fn read(path: &Path) -> Result<Clip, String> {
    use std::io::Read as _;
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    f.take(MAX_CLIP_BYTES + 1).read_to_end(&mut bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_CLIP_BYTES {
        return Err(format!("{}: larger than {MAX_CLIP_BYTES} bytes", path.display()));
    }
    load_4dgs(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn gpu_splat(g: &weavecraft_splat4d::Gaussian) -> Gaussian {
    Gaussian { pos: g.pos, scale: g.scale, rot: g.rot, color: g.color, opacity: g.opacity }
}

/// An orbit view `degrees` around the y axis, tilted a little, at `distance`.
fn orbit_view(w: u32, h: u32, degrees: f32, distance: f32) -> View {
    let (s, c) = degrees.to_radians().sin_cos();
    let (st, ct) = 15f32.to_radians().sin_cos();
    // R = Rx(tilt) · Ry(orbit)
    let m = [[c, 0.0, s], [st * s, ct, -st * c], [-ct * s, st, ct * c]];
    View::orbit(m, w, h, distance, 50.0)
}

/// Draws splats with the GPU renderer, for the similarity checks.
struct GpuRender;

impl Render for GpuRender {
    fn render(&self, splats: &[weavecraft_splat4d::Gaussian], width: usize, height: usize) -> Vec<[f32; 4]> {
        let (w, h) = (width as u32, height as u32);
        let g: Vec<Gaussian> = splats.iter().map(gpu_splat).collect();
        let view = orbit_view(w, h, 0.0, 3.5);
        let opts = RenderOptions { width: w, height: h, mode: Mode::Sorted, ..RenderOptions::default() };
        weavecraft_splat_gpu::with_shared(|r| {
            r.upload(&g)?;
            r.render(&view, &opts)
        })
        .map(|f| f.px)
        .unwrap_or_else(|_| vec![[0.0; 4]; width * height])
    }
}

fn write_png(path: &str, w: u32, h: u32, px: &[[f32; 4]]) -> Result<(), String> {
    let rgba: Vec<u8> = px.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
    let image = craft_image_codecs::Image::from_u8(w, h, craft_image_codecs::ChannelLayout::Rgba, rgba).map_err(|e| e.to_string())?;
    let bytes =
        craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| format!("{path}: {e}"))
}

fn save(path: &str, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{path}: {e}"))
}

/// The edits the flags ask for.
pub fn edits(args: &[String]) -> Result<EditList, String> {
    let mut e = EditList::default();
    if let Some(v) = flags(args, "--trim", 2)? {
        e.trim_in = v.first().copied();
        e.trim_out = v.get(1).copied();
    }
    if let Some(s) = flag(args, "--speed") {
        e.speed = s.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).ok_or("--speed: a positive number")?;
    }
    e.reverse = args.iter().any(|a| a == "--reverse");
    if let Some(b) = flags(args, "--delete-box", 6)? {
        let at = number(args, "--at", 0.0)?;
        let f = |k: usize| b.get(k).copied().unwrap_or(0.0) as f32;
        let selection = Selection::Box { min: [f(0), f(1), f(2)], max: [f(3), f(4), f(5)], at };
        let range = match (flag(args, "--from"), flag(args, "--to")) {
            (Some(_), Some(_)) => Some(TimeRange { start: number(args, "--from", 0.0)?, end: number(args, "--to", 0.0)? }),
            _ => None,
        };
        e.ops.push(EditOp::Delete { selection, range });
    }
    Ok(e)
}

/// Runs the command: `args` starts after `splat4d`.
pub fn run(args: &[String]) -> Result<(), String> {
    let (Some(cmd), Some(file)) = (args.first(), args.get(1)) else { return Err(USAGE.into()) };
    let clip = read(Path::new(file))?;
    match cmd.as_str() {
        "info" => {
            let j = json!({"duration": clip.duration, "fps": clip.fps, "splats": clip.ids().len(), "keys": clip.key_count(), "frames": clip.frame_count(), "audio": clip.audio.len()});
            println!("{j}");
            Ok(())
        }
        "render" => {
            let png = flag(args, "--png").ok_or("render needs --png")?;
            let w = number(args, "--width", 640.0)?.clamp(8.0, 4096.0) as u32;
            let h = number(args, "--height", 360.0)?.clamp(8.0, 4096.0) as u32;
            let t = number(args, "--time", 0.0)?;
            let splats: Vec<Gaussian> = clip.sample(t).iter().map(|(_, g)| gpu_splat(g)).collect();
            let view = orbit_view(w, h, number(args, "--orbit", 0.0)? as f32, 3.5);
            let opts = RenderOptions { width: w, height: h, ..RenderOptions::default() };
            let frame = weavecraft_splat_gpu::with_shared(|r| {
                r.upload(&splats)?;
                r.render(&view, &opts)
            })
            .map_err(|e| e.to_string())?;
            write_png(&png, w, h, &frame.px)?;
            println!("{}", json!({"time": t, "splats": splats.len()}));
            Ok(())
        }
        "edit" => {
            let out = flag(args, "--out").ok_or("edit needs --out")?;
            let e = edits(args)?;
            let bytes = export_4dgs(&clip, &e, &SaveOptions::default()).map_err(|e| e.to_string())?;
            save(&out, &bytes)?;
            println!("{}", json!({"bytes": bytes.len()}));
            Ok(())
        }
        "simplify" => {
            let out = flag(args, "--out").ok_or("simplify needs --out")?;
            let o = SimplifyOptions {
                target_ratio: number(args, "--ratio", 0.5)?.clamp(0.01, 1.0) as f32,
                section_seconds: number(args, "--section", 2.0)?.clamp(0.1, 3600.0),
                ..SimplifyOptions::default()
            };
            let small = simplify(&clip, &o, &mut |done, total| {
                println!("{}", json!({"stage": "simplify", "section": done, "of": total}));
                true
            })
            .map_err(|e| e.to_string())?;
            let times: Vec<f64> = (0..5).map(|k| clip.duration * f64::from(k) / 4.0 * 0.999).collect();
            let sims = similarity_over_time(&clip, &small, &times, &GpuRender, 160, 120).map_err(|e| e.to_string())?;
            save(&out, &save_4dgs(&small, &SaveOptions::default()).map_err(|e| e.to_string())?)?;
            let ssim: Vec<serde_json::Value> = sims.iter().map(|(t, s)| json!([t, s])).collect();
            println!("{}", json!({"before": clip.ids().len(), "after": small.ids().len(), "ssim": ssim}));
            Ok(())
        }
        "mix" => {
            let wav = flag(args, "--wav").ok_or("mix needs --wav")?;
            let seconds = number(args, "--seconds", clip.duration)?.clamp(0.0, 600.0);
            let rate = 48_000u32;
            let mut lib = ClipLibrary::new();
            lib.insert(ClipId(0), clip);
            let tl =
                Timeline { entries: vec![TimelineEntry { clip: ClipId(0), start: 0.0, playback: Playback::new(PlayMode::Once, 1.0), trim: Trim::full() }] };
            let mut out = vec![[0.0f32; 2]; (seconds * f64::from(rate)) as usize];
            // the listener stands where the default view's camera is, facing the clip
            tl.mix(&lib, [0.0, 0.0, 3.5], [0.0, 0.0, -1.0], 0.0, &mut out, rate).map_err(|e| e.to_string())?;
            let interleaved: Vec<f32> = out.iter().flatten().copied().collect();
            save(&wav, &stereo_wav(&interleaved, rate))?;
            println!("{}", json!({"frames": out.len()}));
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// A 32-bit float stereo WAV.
fn stereo_wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 4) as u32;
    let mut v = Vec::with_capacity(44 + data as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&3u16.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 8).to_le_bytes());
    v.extend_from_slice(&8u16.to_le_bytes());
    v.extend_from_slice(&32u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_become_edits() {
        let e =
            edits(&args(&["edit", "c", "--trim", "0.5", "2", "--speed", "2", "--reverse", "--delete-box", "-1", "-1", "-1", "0", "1", "1", "--at", "0.25"]))
                .unwrap();
        assert_eq!((e.trim_in, e.trim_out, e.speed, e.reverse, e.ops.len()), (Some(0.5), Some(2.0), 2.0, true, 1));
        assert!(edits(&args(&["edit", "c", "--trim", "0.5"])).is_err());
        assert!(edits(&args(&["edit", "c", "--speed", "-1"])).is_err());
    }

    #[test]
    fn a_missing_or_bad_clip_is_an_error() {
        assert!(run(&args(&["info", "/no/such.4dgs"])).is_err());
        let p = std::env::temp_dir().join(format!("wc-bad-{}.4dgs", std::process::id()));
        let _ = std::fs::write(&p, b"not a clip");
        assert!(run(&args(&["info", &p.display().to_string()])).is_err());
        let _ = std::fs::remove_file(&p);
        assert!(run(&args(&[])).is_err());
    }

    #[test]
    fn the_wav_header_is_well_formed() {
        let w = stereo_wav(&[0.0, 0.5, -0.5, 1.0], 48_000);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(w.len(), 44 + 16);
        assert_eq!(u16::from_le_bytes([w[22], w[23]]), 2);
    }
}
