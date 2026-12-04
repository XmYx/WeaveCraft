use super::*;
use crate::device::processor;
use crate::testutil::{keys, write_zeros};

/// The published checkpoint's tensor names and shapes (from its safetensors header).
const KEYS: &str = include_str!("keys.txt");

fn placeholder(segment: usize) -> Separator {
    let dev = processor();
    Separator { net: StemNet::new(&dev), device: dev, place: "processor", segment }
}

fn tone(freq: f64, rate: f64, n: usize) -> Vec<f32> {
    (0..n).map(|i| (0.5 * (2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin()) as f32).collect()
}

fn crossings(x: &[f32]) -> usize {
    x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count()
}

#[test]
fn the_network_names_every_weight_as_the_checkpoint_does() {
    let all = keys(KEYS);
    assert_eq!(all.len(), 533);
    let dir = tempfile::tempdir().unwrap();
    let dev = processor();

    let good = dir.path().join("good.safetensors");
    write_zeros(&good, &all);
    let loaded = fill_remapped(StemNet::new(&dev), &good, &REMAP);
    assert!(loaded.is_ok(), "{:?}", loaded.err());

    // One weight short: refused, never half-filled.
    let short = dir.path().join("short.safetensors");
    write_zeros(&short, &all[1..]);
    assert!(fill_remapped(StemNet::new(&dev), &short, &REMAP).is_err());

    // Without the renaming, the residual branches' numbered layers do not fit.
    assert!(fill_remapped(StemNet::new(&dev), &good, &[]).is_err());
}

#[test]
fn a_half_precision_checkpoint_loads_and_runs_on_the_processor() {
    // The published file stores 16-bit floats, which the processor backend cannot hold; they
    // must be widened as they are read, or the load aborts the process.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("half.safetensors");
    crate::testutil::write_zeros_as(&path, &keys(KEYS), "F16", 2);
    let dev = processor();
    let net = fill_remapped(StemNet::new(&dev), &path, &REMAP).unwrap();
    let model = Separator { net, device: dev, place: "processor", segment: 4096 };
    let x = tone(220.0, 44_100.0, 5000);
    assert_eq!(model.run_channels(&[&x], 44_100.0, &RunCx::detached()).unwrap().len(), 4);
}

#[test]
fn the_spectrogram_inverts_back_to_the_signal() {
    // The network's spectrogram keeps only the frames that cover the signal, so the first and
    // last 1.5 hops come back faded (the waveform branch carries them); everything between is
    // exact.
    let edge = HOP / 2 * 3;
    for n in [HOP * 8, HOP * 8 + 17, 9000] {
        let x: Vec<f32> = (0..n).map(|i| ((i as f32 * 0.013).sin() + (i as f32 * 0.21).cos() * 0.3) * 0.5).collect();
        let s = spec(&x);
        assert_eq!((s.bins, s.frames), (BINS, n.div_ceil(HOP)));
        let back = ispec(&s.re, &s.im, s.frames, n);
        assert_eq!(back.len(), n);
        let err = x[edge..n - edge].iter().zip(&back[edge..n - edge]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-3, "n = {n}: off by {err}");
        let faded = (x[0] - back[0]).abs();
        assert!(faded > 1e-3, "the first sample is faded, as the network was trained");
    }
}

#[test]
fn resampling_keeps_pitch_and_level() {
    let x = tone(1000.0, 48_000.0, 48_000);
    let y = dsp::resample(&x, 48_000.0, SAMPLE_RATE);
    assert_eq!(y.len(), 44_100);
    // The same number of cycles in the same time.
    assert!(crossings(&x).abs_diff(crossings(&y)) <= 2, "{} vs {}", crossings(&x), crossings(&y));
    let peak = |v: &[f32]| v[2000..v.len() - 2000].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!((peak(&y) - peak(&x)).abs() < 0.02);

    // There and back again lands near where it started, away from the edges.
    let z = dsp::resample(&y, SAMPLE_RATE, 48_000.0);
    assert_eq!(z.len(), x.len());
    let err = x[2000..46_000].iter().zip(&z[2000..46_000]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(err < 0.01, "{err}");

    // A tone above the new Nyquist frequency is removed, not folded back.
    let high = tone(23_000.0, 48_000.0, 48_000);
    let down = dsp::resample(&high, 48_000.0, 22_050.0);
    assert!(peak(&down) < 0.05, "{}", peak(&down));
}

#[test]
fn hostile_spectrogram_inputs_do_not_crash() {
    for x in [vec![], vec![0.3], vec![1.0, -1.0], vec![f32::MAX, f32::MIN, 0.0]] {
        let s = spec(&x);
        let _ = ispec(&s.re, &s.im, s.frames, x.len());
    }
    assert_eq!(ispec(&[], &[], 3, 100).len(), 100, "missing values read as silence");
    assert!(dsp::resample(&[], 48_000.0, SAMPLE_RATE).is_empty());
    assert_eq!(dsp::resample(&[0.5; 10], f64::NAN, SAMPLE_RATE), vec![0.5; 10]);
}

#[test]
fn a_song_runs_end_to_end_on_placeholder_weights() {
    // Short segments keep the processor run quick; three of them cover the clip with overlap.
    let model = placeholder(4096);
    let x = tone(220.0, 48_000.0, 9000);
    let stems = model.run_channels(&[&x], 48_000.0, &RunCx::detached()).unwrap();
    assert_eq!(stems.len(), 4);
    for s in &stems {
        assert_eq!(s.len(), x.len(), "each stem is as long as the clip, at its rate");
        assert!(s.iter().all(|v| v.is_finite()));
    }

    // Two channels, through the runtime's request shape.
    let mut model = placeholder(4096);
    let sound = || Input::Sound(Arc::new(Sound::new(44_100.0, x.clone()).unwrap()));
    let request = Request::new().with(sound()).unwrap().with(sound()).unwrap();
    let Output::Many(parts) = model.run(&request, &RunCx::detached()).unwrap() else { panic!("four sounds") };
    assert_eq!(parts.len(), 4);
    assert!(parts.iter().all(|p| matches!(p, Output::Sound(s) if s.samples.len() == x.len() && s.rate == 44_100.0)));

    // Nothing to separate, or too many channels.
    assert!(model.run(&Request::new(), &RunCx::detached()).is_err());
    assert!(model.run_channels(&[&x, &x, &x], 48_000.0, &RunCx::detached()).is_err());
    let empty = model.run_channels(&[&[]], 48_000.0, &RunCx::detached()).unwrap();
    assert!(empty.iter().all(Vec::is_empty));
}
