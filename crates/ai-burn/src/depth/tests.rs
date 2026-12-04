use super::*;
use crate::device::processor;

/// The published checkpoint's tensor names and shapes (from its safetensors header).
const KEYS: &str = include_str!("keys.txt");

fn keys() -> Vec<(String, Vec<usize>)> {
    crate::testutil::keys(KEYS)
}

use crate::testutil::write_zeros;

#[test]
fn the_network_names_every_weight_as_the_checkpoint_does() {
    let all = keys();
    assert_eq!(all.len(), 287);
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.safetensors");
    write_zeros(&good, &all);
    let dev = processor();
    assert!(fill(DepthNet::new(&Config::SMALL, &dev), &good).is_ok(), "{:?}", fill(DepthNet::new(&Config::SMALL, &dev), &good).err());

    // One weight short: refused, never half-filled.
    let short = dir.path().join("short.safetensors");
    write_zeros(&short, &all[1..]);
    assert!(fill(DepthNet::new(&Config::SMALL, &dev), &short).is_err());

    // Not a weights file at all.
    let junk = dir.path().join("junk.safetensors");
    std::fs::write(&junk, b"\xff\xff\xff\xff\xff\xff\xff\x7fgarbage").unwrap();
    assert!(fill(DepthNet::new(&Config::SMALL, &dev), &junk).is_err());
}

#[test]
fn the_forward_pass_returns_one_value_per_input_pixel() {
    let dev = processor();
    let net = DepthNet::new(&Config::SMALL, &dev);
    for (w, h) in [(28usize, 28usize), (42, 28)] {
        let x = Tensor::<4>::zeros([1, 3, h, w], &dev);
        let y = net.forward(x, &Config::SMALL);
        assert_eq!(y.dims(), [1, 1, h, w]);
        let v = y.into_data().try_to_vec::<f32>().unwrap();
        assert!(v.iter().all(|v| v.is_finite() && *v >= 0.0));
    }
}

#[test]
fn input_sizes_are_patch_multiples_near_the_detail() {
    assert_eq!(input_size(1920, 1080, 518.0), (924, 518));
    assert_eq!(input_size(518, 518, 518.0), (518, 518));
    let (w, h) = input_size(4096, 16, 518.0);
    assert!(w <= 1400 && w % 14 == 0 && h % 14 == 0 && h >= 14);
    let (w, h) = input_size(1, 1, f64::NAN);
    assert_eq!((w, h), (518, 518));
    assert_eq!(input_size(320, 180, 140.0), (252, 140));
}

#[test]
fn a_picture_runs_end_to_end_on_placeholder_weights() {
    let dev = processor();
    let model = Depth { net: DepthNet::new(&Config::SMALL, &dev), device: dev, place: "processor" };
    let p = Picture::new(30, 20, vec![[0.5, 0.4, 0.3, 1.0]; 600]).unwrap();
    let field = model.infer(&p, 140.0).unwrap();
    assert_eq!((field.width, field.height), (30, 20));
}
