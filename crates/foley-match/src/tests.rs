use super::*;

const RATE: f64 = 48_000.0;

fn patch(kind: &str, params: &[(&str, f64)]) -> Patch {
    let def = weavecraft_nodes::def(kind).unwrap();
    let mut p: BTreeMap<String, f64> = def.params.iter().map(|q| (q.key.clone(), q.default)).collect();
    for (k, v) in params {
        p.insert((*k).into(), *v);
    }
    Patch { kind: kind.into(), name: kind.into(), params: p }
}

/// A "recording" made by playing a known patch: three hits.
fn recording(p: &Patch) -> Recording {
    let hits = [(0.05, 1.0), (0.6, 0.7), (1.2, 0.9)];
    Recording::new(RATE, render(p, RATE, 1.8, &hits).unwrap()).unwrap()
}

#[test]
fn the_library_covers_every_foley_choice() {
    let lib = library();
    assert!(lib.iter().any(|p| p.name == "Impact · Metal"));
    assert!(lib.iter().any(|p| p.name == "Footsteps · Snow"));
    assert!(lib.iter().any(|p| p.kind == "foley.wind"));
    let mut names: Vec<_> = lib.iter().map(|p| p.name.clone()).collect();
    names.dedup();
    assert_eq!(names.len(), lib.len(), "names are unique");
}

#[test]
fn onsets_are_found_where_the_hits_are() {
    let rec = recording(&patch("foley.impact", &[("material", 1.0)]));
    let found = onsets(&rec.samples, RATE);
    assert_eq!(found.len(), 3, "{found:?}");
    for (got, want) in found.iter().zip([0.05, 0.6, 1.2]) {
        assert!((got.0 - want).abs() < 0.02, "{got:?} vs {want}");
    }
}

#[test]
fn a_recording_finds_the_patch_that_made_it() {
    for (kind, choice, value, name) in [
        ("foley.impact", "material", 1.0, "Impact · Metal"),
        ("foley.impact", "material", 0.0, "Impact · Wood"),
        ("foley.footstep", "surface", 0.0, "Footsteps · Gravel"),
    ] {
        let rec = recording(&patch(kind, &[(choice, value)]));
        let ranked = rank(&rec, &library());
        assert_eq!(ranked[0].patch.name, name, "{:?}", ranked.iter().take(3).map(|m| (&m.patch.name, m.distance)).collect::<Vec<_>>());
        assert!(ranked[0].distance < ranked[1].distance);
    }
}

#[test]
fn quieter_recordings_match_the_same_patch() {
    let mut rec = recording(&patch("foley.impact", &[("material", 2.0)]));
    rec.samples.iter_mut().for_each(|s| *s *= 0.1);
    let ranked = rank(&rec, &library());
    assert_eq!(ranked[0].patch.name, "Impact · Glass");
}

#[test]
fn fitting_recovers_a_size_and_the_level() {
    let truth = patch("foley.impact", &[("material", 1.0), ("pitch", 1500.0), ("decay", 0.5), ("gain", 0.3)]);
    let rec = recording(&truth);
    let start = patch("foley.impact", &[("material", 1.0)]);
    let before = rank(&rec, std::slice::from_ref(&start))[0].distance;
    let fitted = fit(&rec, &start, 24);
    assert!(fitted.distance < before * 0.5, "{} → {}", before, fitted.distance);
    let pitch = fitted.patch.params["pitch"];
    assert!((pitch / 1500.0).log2().abs() < 0.25, "size {pitch} Hz, want about 1500");
    let gain = fitted.patch.params["gain"];
    assert!((gain - 0.3).abs() < 0.15, "gain {gain}");
}

#[test]
fn hostile_recordings_are_refused_or_survive() {
    assert!(Recording::new(f64::NAN, vec![0.1; 10]).is_err());
    assert!(Recording::new(48_000.0, vec![0.0; 4800]).is_err(), "silence");
    let rec = Recording::new(48_000.0, vec![f32::NAN, 1.0, -1.0, f32::INFINITY]).unwrap();
    let d = describe(&rec.samples, rec.rate);
    assert!(d.centroid.is_finite() && d.level.is_finite());
    let _ = rank(&rec, &library()[..2]);
    let long = Recording::new(8000.0, vec![0.5; 8000 * 60]).unwrap();
    assert!(long.seconds() <= MAX_SECONDS);
}

#[test]
fn a_fitted_patch_becomes_a_playable_document() {
    let p = patch("foley.impact", &[("material", 1.0), ("pitch", 900.0)]);
    let doc = document(&p, "fit").unwrap();
    assert_eq!(doc.graph.node_count(), 3, "metro, impact, output");
    let r = weavecraft_sched::render(&doc, 1.0);
    assert!(r.audio.iter().any(|s| s.abs() > 1e-3), "it sounds");
    let wind = document(&patch("foley.wind", &[]), "wind").unwrap();
    assert_eq!(wind.graph.node_count(), 2, "no trigger, no metro");
}
