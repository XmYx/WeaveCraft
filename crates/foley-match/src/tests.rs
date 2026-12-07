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

mod catalog_tests {
    use super::*;
    use crate::catalog::*;

    #[test]
    fn the_library_holds_models_and_voice_presets_with_tags_to_filter_by() {
        let lib = builtin();
        assert!(lib.iter().any(|e| e.origin == Origin::Rack && e.patch.kind == "voice.machine"));
        let metal: Vec<_> = lib.iter().filter(|e| matches(e, "", &["metal".to_string()])).collect();
        assert!(metal.iter().any(|e| e.patch.name == "Impact · Metal"));
        assert!(metal.iter().all(|e| e.tags.contains(&"metal".to_string())));
        assert!(lib.iter().filter(|e| matches(e, "orc", &[])).count() == 1, "words find names");
        assert!(lib.iter().filter(|e| matches(e, "", &["voice".into(), "monster".into()])).all(|e| e.origin == Origin::Rack));
        assert!(all_tags(&lib).contains(&"ambience".to_string()));
        assert!(!lib.iter().find(|e| e.origin == Origin::Rack).unwrap().is_source());
    }

    #[test]
    fn the_map_puts_alike_sounds_together() {
        let lib = builtin();
        let pick = |name: &str| lib.iter().find(|e| e.patch.name == name).unwrap().clone();
        let entries = vec![pick("Impact · Metal"), pick("Impact · Metal"), pick("Wind"), pick("Creature Voice · Giant")];
        let descs = describe_all(&entries, || {});
        assert!(descs.iter().all(Option::is_some), "every entry is heard, racks through the test voice");
        let at = layout(&descs);
        let d = |a: usize, b: usize| ((at[a][0] - at[b][0]).powi(2) + (at[a][1] - at[b][1]).powi(2)).sqrt();
        assert!(d(0, 1) < 0.01, "the same sound lands in the same place");
        assert!(d(0, 2) > 0.2 && d(0, 3) > 0.2, "other sounds land apart");
        assert!(at.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
        assert_eq!(layout(&[None, None]), vec![[0.5, 0.5]; 2]);
    }

    #[test]
    fn saved_patches_come_back_and_hostile_files_are_refused() {
        let dir = std::env::temp_dir().join(format!("weavecraft-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = patch("foley.impact", &[("pitch", 1234.0)]);
        p.name = "My Bell".into();
        let a = save(&dir, &p, &parse_tags("Bell, metal  bell")).unwrap();
        let b = save(&dir, &p, &[]).unwrap();
        assert_ne!(a, b, "a taken name is numbered");
        std::fs::write(dir.join("bad.patch.json"), "{not json").unwrap();
        std::fs::write(dir.join("evil.patch.json"), r#"{"name":"x","kind":"foley.impact","params":{"pitch":1e308,"gain":-5}}"#).unwrap();
        std::fs::write(dir.join("text.patch.json"), r#"{"name":"t","kind":"data.text"}"#).unwrap();
        let (got, bad) = read_dir(&dir);
        assert_eq!(bad, 2, "unreadable and soundless files are counted, not read");
        let mine = got.iter().find(|e| e.origin == Origin::Saved(a.clone())).unwrap();
        assert_eq!(mine.patch.params["pitch"], 1234.0);
        assert_eq!(mine.tags, vec!["bell".to_string(), "metal".into(), "saved".into()]);
        let evil = got.iter().find(|e| e.patch.name == "x").unwrap();
        let def = weavecraft_nodes::def("foley.impact").unwrap();
        for q in &def.params {
            let v = evil.patch.params[&q.key];
            assert!(v >= q.min && v <= q.max, "{} = {v} is held to its range", q.key);
        }
        let spec = mine.spec([0.0, 0.0]).unwrap();
        assert_eq!(spec.name, "My Bell");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
