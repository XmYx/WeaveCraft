use super::*;
use crate::device::processor;
use crate::testutil::{keys, write_zeros};

#[test]
fn the_unet_names_every_weight_as_the_checkpoint_does() {
    let all = keys(include_str!("keys.txt"));
    assert_eq!(all.len(), 450);
    let dev = processor();
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.safetensors");
    write_zeros(&good, &all);
    let r = fill(UNet::new(&Config::DDPM_256, &dev), &good);
    assert!(r.is_ok(), "{:?}", r.err());
    let short = dir.path().join("short.safetensors");
    write_zeros(&short, &all[1..]);
    assert!(fill(UNet::new(&Config::DDPM_256, &dev), &short).is_err());
}

const TINY: Config = Config { channels: [32, 32, 32, 32, 32, 32], attention: 4, layers: 2 };

#[test]
fn the_unet_keeps_the_picture_shape() {
    let dev = processor();
    let net = UNet::new(&TINY, &dev);
    let y = net.forward(Tensor::<4>::zeros([1, 3, 64, 64], &dev), 500.0);
    assert_eq!(y.dims(), [1, 3, 64, 64]);
}

#[test]
fn the_schedule_and_steps_follow_the_training_setup() {
    let s = schedule();
    assert_eq!(s.len(), 1000);
    assert!((s[0] - (1.0 - 1e-4)).abs() < 1e-12);
    assert!(s.windows(2).all(|w| w[1] < w[0]));
    assert!(s[999] < 1e-4);
    assert_eq!(timesteps(4, 1.0), vec![750, 500, 250, 0]);
    assert_eq!(timesteps(4, 0.5), vec![250, 0]);
    assert_eq!(timesteps(4, 0.0), vec![0]);
    assert_eq!(timesteps(0, f64::NAN).len(), 1);
}

#[test]
fn noise_is_repeatable_and_standard() {
    let a = noise(3, 20_000);
    assert_eq!(a, noise(3, 20_000));
    assert_ne!(a, noise(4, 20_000));
    let mean = a.iter().sum::<f32>() / a.len() as f32;
    let var = a.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / a.len() as f32;
    assert!(mean.abs() < 0.03 && (var - 1.0).abs() < 0.05, "{mean} {var}");
    assert!(a.iter().all(|v| v.is_finite()));
}
