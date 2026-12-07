//! Batch repair: one chain of repair steps (or each file's own proposed chain) over many files,
//! with an optional loudness target, keeping every channel, the sample rate and the markers.
//! `weavecraft-cli spectral batch` and the Spectral workspace's Batch section both run it.
//!
//! Every channel goes through the same steps, so a stereo or surround file keeps its image. The
//! loudness target is measured and limited across all channels together, for the layouts the
//! loudness standard weights (mono, stereo, 5.1, 7.1 and 7.1.2). Each file is read whole and is
//! held to [`crate::wide_wav::MAX_READ_SAMPLES`]; a file that fails is named with its reason and
//! the rest carry on.

use std::path::{Path, PathBuf};

use weavecraft_nodes::chain;
use weavecraft_spectral::assist::{self, Step};
use weavecraft_spectral::matching::{self, Layout};

use crate::wide_wav;

/// The most files one batch takes.
pub const MAX_FILES: usize = 10_000;
/// The file name extensions a folder is searched for.
pub const AUDIO_EXT: &[&str] = &["wav", "wave", "aif", "aiff", "flac", "mp3", "ogg", "opus", "m4a", "aac", "caf"];

/// What a batch does to each file.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The steps every file goes through; `None` runs each file's own proposed chain (the
    /// repair assistant on the file's mix).
    pub steps: Option<Vec<Step>>,
    /// Bring each file to this integrated loudness (LUFS) under the true-peak ceiling (dBTP).
    pub loudness: Option<(f64, f64)>,
}

/// One file's result.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Outcome {
    pub file: PathBuf,
    /// Where the result was written.
    pub out: PathBuf,
    /// The node types that ran, in order.
    pub steps: Vec<String>,
    pub channels: u16,
    /// The loudness after, LUFS, when a target was set.
    pub lufs: Option<f64>,
}

/// The files named by `paths`: files as they are, folders searched (not recursively) for audio
/// files, in name order. Refuses more than [`MAX_FILES`] or none.
pub fn inputs(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut found: Vec<PathBuf> = std::fs::read_dir(p)
                .map_err(|e| format!("{}: {e}", p.display()))?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|f| f.is_file() && f.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXT.contains(&e.to_lowercase().as_str())))
                .take(MAX_FILES + 1)
                .collect();
            found.sort();
            files.extend(found);
        } else {
            files.push(p.clone());
        }
        if files.len() > MAX_FILES {
            return Err(format!("a batch takes at most {MAX_FILES} files"));
        }
    }
    if files.is_empty() {
        return Err("name the files or folders to process".into());
    }
    Ok(files)
}

/// Where `file`'s result goes in `dir`: its name with `.wav`, never `file` itself.
pub fn destination(file: &Path, dir: &Path) -> PathBuf {
    let stem = file.file_stem().and_then(|s| s.to_str()).map(weavecraft_core::clean_name).filter(|s| !s.is_empty()).unwrap_or_else(|| "out".into());
    let dest = dir.join(format!("{stem}.wav"));
    if same_file(&dest, file) { dir.join(format!("{stem} repaired.wav")) } else { dest }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Runs `plan` on `file` and writes the result into `dir` as a float WAV with the file's
/// channels, sample rate and markers. `cancel` is asked between steps.
pub fn one(file: &Path, plan: &Plan, dir: &Path, cancel: &dyn Fn() -> bool) -> Result<Outcome, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let ext = file.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
    let wide = wide_wav::read(&bytes, ext.as_deref()).map_err(|e| format!("{}: {e}", file.display()))?;
    let n = usize::from(wide.channels.max(1));
    let sr = weavecraft_spectral::rate(wide.sample_rate);
    let mut channels: Vec<Vec<f32>> = (0..n).map(|c| wide.samples.iter().skip(c).step_by(n).copied().collect()).collect();
    let steps = match &plan.steps {
        Some(s) => s.clone(),
        None => {
            let frames = channels.first().map_or(0, Vec::len);
            let mix: Vec<f32> = (0..frames).map(|i| channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / n as f32).collect();
            assist::chain(&assist::diagnose(&mix, sr))
        }
    };
    chain::check(&steps)?;
    for c in &mut channels {
        for s in &steps {
            if cancel() {
                return Err("cancelled".into());
            }
            let len = c.len();
            *c = chain::run_in(c, 0..len, sr, s)?;
        }
    }
    let lufs = match plan.loudness {
        Some((target, ceiling)) => {
            let layout = Layout::of(n).ok_or_else(|| format!("no loudness layout for {n} channels (mono, stereo, 5.1, 7.1 or 7.1.2)"))?;
            Some(matching::optimise(&mut channels, sr, layout, target, ceiling)?.after)
        }
        None => None,
    };
    let frames = channels.iter().map(Vec::len).max().unwrap_or(0);
    let interleaved: Vec<f32> = (0..frames).flat_map(|i| channels.iter().map(move |c| c.get(i).copied().unwrap_or(0.0))).collect();
    let out_bytes = wide_wav::write(&interleaved, wide.channels, sr, craft_audio::pcm_export::SampleFormat::Float32, &wide.markers, None)?;
    let dest = destination(file, dir);
    craft_atomic::atomic_write(&dest, &out_bytes).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(Outcome { file: file.to_path_buf(), out: dest, steps: steps.into_iter().map(|s| s.node).collect(), channels: wide.channels, lufs })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-batch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn wav(path: &Path, channels: &[Vec<f32>], sr: u32) {
        let n = channels.len();
        let frames = channels[0].len();
        let inter: Vec<f32> = (0..frames).flat_map(|i| channels.iter().map(move |c| c[i])).collect();
        let marks = [wide_wav::Marker { frame: 1000, name: "Take".into() }];
        let bytes = wide_wav::write(&inter, n as u16, sr, craft_audio::pcm_export::SampleFormat::Float32, &marks, None).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn tone(hz: f64, amp: f64, secs: f64, sr: u32) -> Vec<f32> {
        (0..(secs * f64::from(sr)) as usize).map(|k| (amp * (std::f64::consts::TAU * hz * k as f64 / f64::from(sr)).sin()) as f32).collect()
    }

    #[test]
    fn a_surround_file_keeps_its_channels_and_markers_and_reaches_the_loudness_target() {
        let d = temp("surround");
        let sr = 48_000;
        let chans: Vec<Vec<f32>> = (0..10).map(|c| tone(200.0 + 50.0 * c as f64, 0.05, 3.0, sr)).collect();
        let f = d.join("bed.wav");
        wav(&f, &chans, sr);
        let out = d.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let plan = Plan { steps: Some(Vec::new()), loudness: Some((-20.0, -1.0)) };
        let r = one(&f, &plan, &out, &|| false).unwrap();
        assert_eq!(r.channels, 10, "7.1.2 stays 7.1.2");
        assert!(r.lufs.is_some_and(|l| (l + 20.0).abs() < 0.5), "{:?}", r.lufs);
        let back = wide_wav::read(&std::fs::read(&r.out).unwrap(), Some("wav")).unwrap();
        assert_eq!((back.channels, back.sample_rate, back.frames()), (10, sr, 144_000));
        assert_eq!(back.markers.first().map(|m| (m.frame, m.name.as_str())), Some((1000, "Take")));
        // three channels have no loudness layout: named, not guessed
        let g = d.join("three.wav");
        wav(&g, &chans[..3], sr);
        assert!(one(&g, &plan, &out, &|| false).unwrap_err().contains("3 channels"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn each_file_gets_its_own_proposed_chain_and_a_bad_file_is_named() {
        let d = temp("auto");
        let sr = 48_000;
        let hum: Vec<f32> = tone(440.0, 0.3, 2.0, sr).iter().zip(tone(50.0, 0.2, 2.0, sr)).map(|(a, b)| a + b).collect();
        wav(&d.join("a.wav"), &[hum.clone(), hum], sr);
        std::fs::write(d.join("b.wav"), b"not audio").unwrap();
        std::fs::write(d.join("notes.txt"), b"skip me").unwrap();
        let files = inputs(std::slice::from_ref(&d)).unwrap();
        assert_eq!(files.len(), 2, "only audio files are taken from a folder");
        let out = d.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let plan = Plan { steps: None, loudness: None };
        let a = one(&files[0], &plan, &out, &|| false).unwrap();
        let mix: Vec<f32> = tone(440.0, 0.3, 2.0, sr).iter().zip(tone(50.0, 0.2, 2.0, sr)).map(|(a, b)| a + b).collect();
        let proposed: Vec<String> = assist::chain(&assist::diagnose(&mix, weavecraft_spectral::rate(sr))).into_iter().map(|s| s.node).collect();
        assert!(!proposed.is_empty(), "the hummy file gets a proposal");
        assert_eq!(a.steps, proposed, "the file's own proposed chain ran");
        assert_eq!(a.channels, 2);
        assert!(one(&files[1], &plan, &out, &|| false).is_err());
        let gain = Plan { steps: Some(vec![Step { node: "audio.gain".into(), params: Vec::new() }]), loudness: None };
        assert!(one(&files[0], &gain, &out, &|| true).is_err(), "cancel stops it");
        assert!(inputs(&[]).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_result_never_overwrites_its_source() {
        let d = temp("same");
        let f = d.join("take.wav");
        std::fs::write(&f, b"x").unwrap();
        assert_ne!(destination(&f, &d), f);
        assert_eq!(destination(&f, &d.join("other")), d.join("other").join("take.wav"));
        let _ = std::fs::remove_dir_all(d);
    }
}
