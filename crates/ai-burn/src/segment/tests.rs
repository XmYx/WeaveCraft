use super::*;
use crate::device::processor;
use crate::testutil::{keys, write_zeros};

#[test]
fn both_select_models_name_every_weight_as_their_checkpoints_do() {
    let dev = processor();
    for (cfg, text) in [(Config::SLIM, include_str!("keys-fast.txt")), (Config::BASE, include_str!("keys-base.txt"))] {
        let all = keys(text);
        assert_eq!(all.len(), 314);
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.safetensors");
        write_zeros(&good, &all);
        let r = fill(Sam::new(&cfg, &dev), &good);
        assert!(r.is_ok(), "{:?}: {:?}", cfg, r.err());
        let short = dir.path().join("short.safetensors");
        write_zeros(&short, &all[..all.len() - 1]);
        assert!(fill(Sam::new(&cfg, &dev), &short).is_err());
    }
    // The fast checkpoint does not fit the base network.
    let dir = tempfile::tempdir().unwrap();
    let fast = dir.path().join("fast.safetensors");
    write_zeros(&fast, &keys(include_str!("keys-fast.txt")));
    assert!(fill(Sam::new(&Config::BASE, &dev), &fast).is_err());
}

/// A narrow network with only windowed attention: the same shapes through every stage, cheap
/// enough for the processor.
const TINY: Config = Config { width: 24, heads: 2, mlp: 48, depth: 2, window: 14, globals: [99, 99, 99, 99] };

#[test]
fn clicks_give_masks_at_the_low_resolution() {
    let dev = processor();
    let net = Sam::new(&TINY, &dev);
    let emb = net.embed(Tensor::<4>::zeros([1, 3, SIDE, SIDE], &dev));
    assert_eq!(emb.dims(), [1, 256, 64, 64]);
    let pe = net.image_pe(&dev);
    assert_eq!(pe.dims(), [1, 256, 64, 64]);
    let (m, s) = net.decode(emb.clone(), pe.clone(), &[(100.0, 200.0)], &[1], &dev);
    assert_eq!(m.dims(), [3, MASK_SIDE, MASK_SIDE], "one click: three candidates");
    assert_eq!(s.dims(), [3]);
    let (m, _) = net.decode(emb, pe, &[(100.0, 200.0), (300.0, 40.0)], &[1, 0], &dev);
    assert_eq!(m.dims(), [1, MASK_SIDE, MASK_SIDE], "several clicks: one mask");
}

#[test]
fn a_picture_and_clicks_give_a_mask_at_the_picture_size_and_the_embedding_is_kept() {
    let dev = processor();
    let mut model =
        Select { card: &SELECT_FAST, net: Sam::new(&TINY, &dev), pe: Tensor::zeros([1, 256, 64, 64], &dev), device: dev, place: "processor", cached: None };
    let p = Picture::new(40, 30, vec![[0.3, 0.6, 0.9, 1.0]; 1200]).unwrap();
    let f = model.run_picture(&p, &[(0.5, 0.5, true)], &RunCx::detached()).unwrap();
    assert_eq!((f.width, f.height), (40, 30));
    assert!(f.values.iter().all(|v| (0.0..=1.0).contains(v)));
    let key = model.cached.as_ref().map(|c| c.key);
    model.run_picture(&p, &[(0.2, 0.2, true), (0.8, 0.8, false)], &RunCx::detached()).unwrap();
    assert_eq!(model.cached.as_ref().map(|c| c.key), key, "the same picture reuses its embedding");
}

#[test]
fn requests_without_a_picture_or_clicks_are_refused() {
    let dev = processor();
    let mut model =
        Select { card: &SELECT_FAST, net: Sam::new(&TINY, &dev), pe: Tensor::zeros([1, 256, 64, 64], &dev), device: dev, place: "processor", cached: None };
    assert!(model.run(&Request::new(), &RunCx::detached()).is_err());
    let p = Arc::new(Picture::new(4, 4, vec![[0.0; 4]; 16]).unwrap());
    let r = Request::new().with(weavecraft_ai::Input::Picture(p)).unwrap();
    assert!(matches!(model.run(&r, &RunCx::detached()), Err(AiError::Input(_))));
}

#[test]
fn inner_sizes_keep_the_aspect() {
    assert_eq!(inner_size(1920, 1080), (1024, 576));
    assert_eq!(inner_size(30, 40), (768, 1024));
    assert_eq!(inner_size(0, 0), (1024, 1024));
}
