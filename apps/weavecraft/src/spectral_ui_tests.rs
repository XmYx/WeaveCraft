//! UI tests for the Spectral workspace's clip panes: note detection and hand correction by
//! click and key, and stems with mute and solo. The accessibility check is on.

use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { workspace: Some(Workspace::Spectral), ..Cli::default() });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

/// Activates a control by keyboard: focus, then Space. The Modules pane is taller than its
/// place in the dock, so a control may sit outside the visible part where a click cannot reach.
fn press(h: &mut Harness<'static, WeaveApp>, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
}

/// Runs frames until the clip job is done.
fn settle(h: &mut Harness<'static, WeaveApp>) {
    // the spinner repaints while a job runs, so step frame by frame until it is done
    for _ in 0..3000 {
        h.step();
        if h.state().clip.busy().is_none() {
            h.run();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the clip job did not finish");
}

/// Mains hum at 50 Hz with the harmonics real hum carries.
fn hum(t: f64, amp: f64) -> f64 {
    (1..=3).map(|h| amp / f64::from(h) * (std::f64::consts::TAU * 50.0 * f64::from(h) * t).sin()).sum()
}

#[test]
fn notes_are_detected_selected_and_corrected_by_keys() {
    let mut h = harness();
    h.get_by_label("Notes").click();
    h.run();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.get_by_label("Detect notes").click();
    settle(&mut h);
    let count = h.state().clip.notes.as_ref().map_or(0, |n| n.notes.len());
    assert!(count >= 4, "{count} notes");
    // click the first note, then reject it with R and move the selection with the arrows
    let first = h.state().clip.notes.as_ref().and_then(|n| n.notes.first().map(|n| n.id));
    h.query_all_by_label_contains("Note A3").next().expect("the first note is a button").click();
    h.run();
    assert_eq!(h.state().clip.selected, first);
    h.key_press(Key::R);
    h.run();
    let n = h.state().clip.notes.as_ref().and_then(|n| n.notes.first().cloned()).unwrap();
    assert!(!n.active, "R rejects the note");
    h.key_press(Key::ArrowRight);
    h.run();
    assert_ne!(h.state().clip.selected, first);
    h.key_press(Key::ArrowUp);
    h.run();
    let sel = h.state().clip.selected.unwrap();
    let edited = h.state().clip.notes.as_ref().and_then(|n| n.get(sel)).map(|n| n.edit.pitch).unwrap();
    assert_eq!(edited, 1.0);
    h.get_by_label("Undo note edit").click();
    h.run();
    assert_eq!(h.state().clip.notes.as_ref().and_then(|n| n.get(sel)).map(|n| n.edit.pitch), Some(0.0));
}

#[test]
fn stems_separate_and_mute() {
    let mut h = harness();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.query_all_by_label("Separate").next().expect("the separate button").click();
    settle(&mut h);
    assert_eq!(h.state().clip.stems.as_ref().map(|s| s.stems.len()), Some(4));
    assert!(h.query_all_by_label("Vocals lane").next().is_some());
    h.query_all_by_label("Mute").next().expect("a mute toggle").click();
    h.run();
    assert_eq!(h.state().clip.mute.first(), Some(&true));
    let mix = h.state().clip.mix();
    let full = h.state().clip.stems.as_ref().map(|s| s.mix(&[], &[])).unwrap();
    assert_ne!(mix, full, "muting a stem changes the mix");
}

/// A device name no machine has, so these tests never make a sound and always see the refusal.
const NO_DEVICE: &str = "weavecraft-no-such-device-for-tests";

#[test]
fn with_no_audio_device_play_says_why_by_keyboard_and_the_exports_write_files() {
    use weavecraft_nodes::analysis::select::Selection;
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness();
    h.state_mut().spectral.playback.device = Some(NO_DEVICE.into());
    h.state_mut().clip.playback.device = Some(NO_DEVICE.into());
    let tone: Vec<f32> = (0..96_000).map(|k| 0.4 * (std::f32::consts::TAU * 330.0 * k as f32 / 48_000.0).sin()).collect();
    h.state_mut().spectral.load(tone, 48_000);
    h.state_mut().spectral.select(Selection::new(0.2, 1.4, 0.0, 24_000.0));
    h.run();
    // Space on the focused Play button plays; with no device it says why and nothing plays
    h.get_by_label("Play Selection").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().status.starts_with("Could not play"), "{}", h.state().status);
    assert!(h.state().spectral.playback.playing().is_none());
    assert_eq!(h.get_by_label("Play Selection").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "not playing reads as not playing");
    assert!(h.query_all_by_label("Play Recording").next().is_some());
    // an empty path is refused with a message; a typed one is written
    h.get_by_label("Export Selection").click();
    h.run();
    assert!(h.state().status.starts_with("Not exported"), "{}", h.state().status);
    h.state_mut().spectral.export_path = dir.join("selection.wav").display().to_string();
    h.get_by_label("Export Selection").click();
    h.run();
    assert!(dir.join("selection.wav").exists(), "{}", h.state().status);
    // the Modules pane: its controls keep their names, the new ones have their own
    h.get_by_label("Modules").click();
    h.run();
    for control in ["Bypass", "Listen to removed", "Loop", "Apply", "Play Preview", "Result file", "Export Result"] {
        let _ = h.get_by_label(control);
    }
    h.state_mut().spectral.mods.choose("gain");
    h.state_mut().spectral.mods.values.insert("gain".into(), -12.0);
    h.state_mut().spectral.result_path = dir.join("result").display().to_string();
    press(&mut h, "Export Result");
    h.run();
    assert!(dir.join("result.wav").exists(), "{}", h.state().status);
    press(&mut h, "Play Preview");
    h.run();
    assert!(h.state().status.starts_with("Could not play"), "{}", h.state().status);
    // the clip panes: the mix and each stem by its own name
    h.get_by_label("Layers").click();
    h.run();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.query_all_by_label("Separate").next().expect("the separate button").click();
    settle(&mut h);
    let _ = h.get_by_label("Play Mix");
    h.get_by_label("Play Vocals").click();
    h.run();
    assert!(h.state().clip.message.starts_with("Could not play"), "{}", h.state().clip.message);
    h.state_mut().clip.stems_dir = dir.join("stems").display().to_string();
    // by keyboard: the pointer still rests on Play Vocals, whose tooltip may cover this row
    h.get_by_label("Export Stems").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(dir.join("stems/vocals.wav").exists(), "{}", h.state().clip.message);
    let _ = std::fs::remove_dir_all(dir);
}

/// The level of `hz` in `x` at 48 kHz, by correlation with a sine and a cosine.
fn level_at(x: &[f32], hz: f64) -> f64 {
    let (mut c, mut s) = (0.0f64, 0.0f64);
    for (k, v) in x.iter().enumerate() {
        let ph = std::f64::consts::TAU * hz * k as f64 / 48_000.0;
        c += f64::from(*v) * ph.cos();
        s += f64::from(*v) * ph.sin();
    }
    2.0 * (c * c + s * s).sqrt() / x.len().max(1) as f64
}

#[test]
fn the_repair_assistant_finds_hum_and_fixes_it_as_one_edit_and_a_repair_module_runs_by_keyboard() {
    use weavecraft_spectral::assist::Problem;
    let mut h = harness();
    h.state_mut().spectral.playback.device = Some(NO_DEVICE.into());
    let x: Vec<f32> = (0..144_000)
        .map(|k| {
            let t = k as f64 / 48_000.0;
            let voice = 0.3 * (std::f64::consts::TAU * 440.0 * t).sin() * (0.6 + 0.4 * (std::f64::consts::TAU * 2.0 * t).sin());
            (voice + hum(t, 0.15)) as f32
        })
        .collect();
    h.state_mut().spectral.load(x.clone(), 48_000);
    h.run();
    h.get_by_label("Modules").click();
    h.run();
    press(&mut h, "Repair Assistant");
    h.run();
    // Diagnose by keyboard
    h.get_by_label("Diagnose").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    let found: Vec<Problem> = h.state().spectral.assistant.findings.iter().map(|f| f.problem).collect();
    assert!(found.contains(&Problem::Hum), "{found:?}");
    assert!(h.query_all_by_label("Hum").next().is_some(), "each finding is a switch named by its problem");
    // only the hum fix: every other finding switched off by keyboard
    for p in found.iter().filter(|p| **p != Problem::Hum) {
        press(&mut h, p.label());
        h.run();
    }
    press(&mut h, "Apply Fixes");
    h.run();
    let after = h.state().spectral.clip().to_vec();
    assert_eq!(after.len(), x.len());
    assert!(level_at(&after[24_000..120_000], 50.0) < 0.5 * level_at(&x[24_000..120_000], 50.0), "{}", h.state().status);
    assert!(level_at(&after[24_000..120_000], 440.0) > 0.7 * level_at(&x[24_000..120_000], 440.0), "the tone stays");
    press(&mut h, "Undo Edit");
    h.run();
    assert_eq!(h.state().spectral.clip(), &x[..], "one undo takes all the fixes back");
    // a repair module chosen from the search runs on the selection
    h.state_mut().spectral.select(weavecraft_nodes::analysis::select::Selection::new(0.5, 2.5, 0.0, 24_000.0));
    h.state_mut().spectral.mods.query = "hum".into();
    h.run();
    h.get_by_label("De-hum").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().spectral.mods.id, "fx.dehum");
    assert!(h.query_all_by_label("Frequency").next().is_some(), "the effect's 50 or 60 Hz switch is a menu");
    press(&mut h, "Apply");
    h.run();
    let fixed = h.state().spectral.clip().to_vec();
    assert!(level_at(&fixed[48_000..96_000], 50.0) < 0.5 * level_at(&x[48_000..96_000], 50.0), "{}", h.state().status);
}

#[test]
fn a_batch_repairs_a_folder_of_files_in_the_background_and_keeps_their_channels() {
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("in")).unwrap();
    let frames: Vec<f32> = (0..48_000)
        .flat_map(|k| {
            let t = k as f64 / 48_000.0;
            let s = (0.3 * (std::f64::consts::TAU * 440.0 * t).sin() + hum(t, 0.2)) as f32;
            [s, s * 0.5]
        })
        .collect();
    let bytes = weavecraft_media::wide_wav::write(&frames, 2, 48_000, craft_audio::pcm_export::SampleFormat::Float32, &[], None).unwrap();
    std::fs::write(dir.join("in/take.wav"), bytes).unwrap();
    let mut h = harness();
    h.get_by_label("Modules").click();
    h.run();
    press(&mut h, "Batch");
    h.run();
    // nothing typed: refused with a reason
    press(&mut h, "Run Batch");
    h.run();
    assert!(h.state().status.starts_with("Batch not started"), "{}", h.state().status);
    h.state_mut().batch.inputs = dir.join("in").display().to_string();
    h.state_mut().batch.out_dir = dir.join("out").display().to_string();
    h.state_mut().batch.loudness = true;
    h.get_by_label("Run Batch").focus();
    h.run();
    h.key_press(Key::Space);
    for _ in 0..3000 {
        h.step();
        if !h.state().batch.running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run();
    assert!(h.state().status.starts_with("Batch finished"), "{}", h.state().status);
    let out = weavecraft_media::wide_wav::read(&std::fs::read(dir.join("out/take.wav")).unwrap(), Some("wav")).unwrap();
    assert_eq!((out.channels, out.frames()), (2, 48_000));
    let left: Vec<f32> = out.samples.iter().step_by(2).copied().collect();
    let src: Vec<f32> = frames.iter().step_by(2).copied().collect();
    assert!(
        level_at(&left[12_000..36_000], 50.0) / level_at(&left[12_000..36_000], 440.0)
            < 0.5 * level_at(&src[12_000..36_000], 50.0) / level_at(&src[12_000..36_000], 440.0),
        "the hum went"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_shaped_selection_is_cut_to_a_layer_that_mixes_back_and_mutes() {
    use weavecraft_nodes::analysis::region::Shape;
    use weavecraft_nodes::analysis::select::Selection;
    let mut h = harness();
    h.state_mut().spectral.playback.device = Some(NO_DEVICE.into());
    let x: Vec<f32> = (0..96_000)
        .map(|k| {
            let t = k as f64 / 48_000.0;
            (0.3 * (std::f64::consts::TAU * 300.0 * t).sin() + 0.3 * (std::f64::consts::TAU * 3_000.0 * t).sin()) as f32
        })
        .collect();
    h.state_mut().spectral.load(x.clone(), 48_000);
    h.run();
    // pick the tool by keyboard
    h.get_by_label("Harmonics").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert_eq!(h.state().spectral.tool, crate::spectral::Tool::Harmonic);
    h.state_mut().spectral.select_shaped(Selection::new(0.2, 1.8, 2_500.0, 3_500.0), Shape::Harmonic { count: 4, cents: 50.0 });
    h.run();
    h.get_by_label("Cut to Layer").click();
    h.run();
    assert_eq!(h.state().spectral.layers.len(), 1, "{}", h.state().status);
    let rest = h.state().spectral.clip().to_vec();
    assert!(level_at(&rest[24_000..72_000], 3_000.0) < 0.05, "the 3 kHz tone left the recording");
    assert!(level_at(&rest[24_000..72_000], 300.0) > 0.25, "the 300 Hz tone stayed");
    let mix = h.state().spectral.mix();
    assert!(x.iter().zip(&mix).all(|(a, b)| (a - b).abs() < 1e-3), "recording and layer sum back to what was recorded");
    h.get_by_label("Mute").click();
    h.run();
    assert!(level_at(&h.state().spectral.mix()[24_000..72_000], 3_000.0) < 0.05, "a muted layer leaves the mix");
    h.get_by_label("Modules").click();
    h.run();
    press(&mut h, "Undo Edit");
    h.run();
    assert!(h.state().spectral.layers.is_empty());
    assert_eq!(h.state().spectral.clip(), &x[..], "one undo takes the cut back");
}

#[test]
fn a_transcript_puts_words_on_the_timeline_and_finding_a_phrase_selects_it() {
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-words-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let srt = dir.join("take.srt");
    std::fs::write(&srt, "1\n00:00:00,500 --> 00:00:01,500\nhello there\n\n2\n00:00:02,000 --> 00:00:03,000\ngeneral kenobi\n").unwrap();
    let mut h = harness();
    h.state_mut().spectral.load(vec![0.1; 48_000 * 4], 48_000);
    h.run();
    // without a speech model, AI Transcribe says why and nothing changes
    h.get_by_label("AI Transcribe").click();
    h.run();
    assert!(h.state().status.starts_with("AI Transcribe did not run"), "{}", h.state().status);
    h.state_mut().words.path = srt.display().to_string();
    h.get_by_label("Import Transcript").click();
    h.run();
    assert_eq!(h.state().words.transcript.as_ref().map(|t| t.words.len()), Some(4), "{}", h.state().status);
    // a word on the timeline selects what it covers
    h.get_by_label("there").click();
    h.run();
    let s = h.state().spectral.selection.clone().expect("a selection");
    assert!(s.start >= 0.9 && s.end <= 1.51, "{s:?}");
    // type a phrase and press Enter
    let field = || -> &'static str { "Find words" };
    h.get_all_by_label(field()).find(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput).expect("the find field").click();
    h.run();
    h.get_all_by_label(field()).find(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput).expect("the find field").type_text("general ken");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let s = h.state().spectral.selection.clone().expect("a selection");
    assert!((s.start - 2.0).abs() < 0.01 && (s.end - 3.0).abs() < 0.01, "{s:?} {}", h.state().status);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn notes_snap_to_a_loaded_tuning_and_the_tempo_lane_edits_by_keys() {
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-scales-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let scl = dir.join("quarter.scl");
    std::fs::write(&scl, "! quarter.scl\nQuarter tones\n 24\n!\n".to_string() + &(1..=24).map(|k| format!(" {}.0\n", k * 50)).collect::<String>()).unwrap();
    let mut h = harness();
    h.get_by_label("Notes").click();
    h.run();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.get_by_label("Detect notes").click();
    settle(&mut h);
    h.state_mut().notes_tools.tuning = crate::notes_tools::TuningKind::Scala;
    h.state_mut().notes_tools.scala_path = scl.display().to_string();
    h.run();
    h.get_by_label("Load Tuning").click();
    h.run();
    assert_eq!(h.state().notes_tools.scala.as_ref().map(|t| t.cents.len()), Some(24), "{}", h.state().clip.message);
    h.get_by_label("Correct Pitch to Scale").click();
    h.run();
    assert!(h.state().clip.message.ends_with("notes edited"), "{}", h.state().clip.message);
    assert!(h.state().clip.can_undo());
    // the tempo lane: detect, pick a beat by keys, delete it, undo
    h.get_by_label("Detect Tempo").click();
    h.run();
    let beats = h.state().notes_tools.tempo.as_ref().map_or(0, |m| m.beats.len());
    assert!(beats >= 4, "{beats} beats");
    h.get_by_label("Tempo lane").focus();
    h.run();
    h.key_press(Key::ArrowRight);
    h.run();
    h.key_press(Key::ArrowRight);
    h.run();
    assert_eq!(h.state().notes_tools.beat, Some(1));
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(h.state().notes_tools.tempo.as_ref().map(|m| m.beats.len()), Some(beats - 1));
    h.get_by_label("Undo Tempo Edit").click();
    h.run();
    assert_eq!(h.state().notes_tools.tempo.as_ref().map(|m| m.beats.len()), Some(beats));
    h.get_by_label("Quantise to Beats").click();
    h.run();
    assert!(h.state().clip.message.ends_with("notes edited"), "{}", h.state().clip.message);
    // MIDI with the chords as a second track
    h.state_mut().clip.path = dir.join("take.wav").display().to_string();
    h.get_by_label("Export MIDI").click();
    h.run();
    let midi = std::fs::read(dir.join("take.mid")).expect("a MIDI file");
    assert!(midi.windows(6).any(|w| w == b"Chords"), "a chord track");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_note_inside_a_chord_is_edited_assigned_and_rendered_by_keys() {
    let mut h = harness();
    h.get_by_label("Notes").click();
    h.run();
    // A3 and E4
    let samples: Vec<f32> = (0..48_000)
        .map(|k| {
            let t = k as f64 / 48_000.0;
            // five harmonics each, as an instrument has (the detector sums harmonics)
            [220.0, 329.63]
                .iter()
                .map(|f| (1..=5).map(|h| 0.15 * (std::f64::consts::TAU * f * f64::from(h) * t).sin() / f64::from(h)).sum::<f64>())
                .sum::<f64>() as f32
        })
        .collect();
    h.state_mut().clip.set_clip(crate::clip::Clip { name: "chord".into(), sample_rate: 48_000, samples: std::sync::Arc::new(samples) });
    h.run();
    h.get_by_label("Chords").click();
    h.run();
    h.get_by_label("Detect chord notes").click();
    for _ in 0..3000 {
        h.step();
        if !h.state().poly.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run();
    let found: Vec<i64> =
        h.state().poly.poly.as_ref().map(|p| p.notes.iter().filter(|n| n.active).map(|n| n.pitch.round() as i64).collect()).unwrap_or_default();
    assert!(found.contains(&57) && found.contains(&64), "{found:?}");
    let e4 = h.state().poly.poly.as_ref().and_then(|p| p.notes.iter().find(|n| n.pitch.round() as i64 == 64).map(|n| n.id)).unwrap();
    h.query_all_by_label_contains("Chord note E4").next().expect("the E4 note is a button").click();
    h.run();
    assert_eq!(h.state().poly.selected, Some(e4));
    h.key_press(Key::ArrowUp);
    h.run();
    let pitch = |h: &Harness<'static, WeaveApp>| h.state().poly.poly.as_ref().and_then(|p| p.notes.iter().find(|n| n.id == e4).map(|n| n.edit.pitch));
    assert_eq!(pitch(&h), Some(1.0));
    h.key_press(Key::A);
    h.run();
    assert!(
        h.state().poly.poly.as_ref().and_then(|p| p.notes.iter().find(|n| n.id == e4).map(|n| n.owner.is_some())).unwrap_or(false),
        "A makes it an overtone of A3"
    );
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::A);
    h.run();
    assert!(h.state().poly.poly.as_ref().and_then(|p| p.notes.iter().find(|n| n.id == e4).map(|n| n.owner.is_none())).unwrap_or(false), "Shift+A frees it");
    h.get_by_label("Render chord edits").click();
    for _ in 0..3000 {
        h.step();
        if !h.state().poly.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run();
    assert!(h.state().clip.rendered.is_some(), "{}", h.state().clip.message);
    h.get_by_label("Undo chord edit").click();
    h.run();
    h.get_by_label("Undo chord edit").click();
    h.run();
    h.get_by_label("Undo chord edit").click();
    h.run();
    assert_eq!(pitch(&h), Some(0.0), "undo takes every edit back");
}

#[test]
fn a_take_is_matched_quantised_and_aligned_to_a_guide_track() {
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-tracks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let demo = crate::clip::Clip::demo();
    // the guide: the same performance 40 ms later
    let mut late = vec![0.0f32; 1_920];
    late.extend(demo.samples.iter().copied());
    let bytes = craft_audio::pcm_export::write_wav(&late, 1, demo.sample_rate, craft_audio::pcm_export::SampleFormat::Float32).unwrap();
    std::fs::write(dir.join("guide.wav"), bytes).unwrap();
    let mut h = harness();
    h.get_by_label("Notes").click();
    h.run();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.get_by_label("Detect notes").click();
    settle(&mut h);
    h.get_by_label("Tracks and guide").click();
    h.run();
    h.state_mut().tracks.path = dir.join("guide.wav").display().to_string();
    h.get_by_label("Add Track").click();
    for _ in 0..3000 {
        h.step();
        if !h.state().tracks.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run();
    assert!(h.state().tracks.items.first().is_some_and(|t| t.notes.is_some()), "{}", h.state().clip.message);
    h.get_by_label("Quantise to Guide").click();
    h.run();
    let shifts: Vec<f64> = h.state().clip.notes.as_ref().map(|n| n.notes.iter().map(|m| m.edit.shift).collect()).unwrap_or_default();
    assert!(shifts.iter().any(|s| *s > 0.02), "the notes move toward the later guide: {shifts:?}");
    h.get_by_label("Match Pitch to Guide").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().clip.message.ends_with("notes edited"), "{}", h.state().clip.message);
    h.get_by_label("Align to Guide").click();
    h.run();
    assert_eq!(h.state().clip.rendered.as_ref().map(|r| r.len()), Some(late.len()), "{}", h.state().clip.message);
    h.get_by_label("Make Double").click();
    for _ in 0..3000 {
        h.step();
        if !h.state().tracks.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.run();
    assert_eq!(h.state().tracks.items.len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_surround_file_at_96_khz_is_edited_channel_by_channel_and_written_back_whole() {
    use weavecraft_media::wide_wav;
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-wide-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sr = 96_000u32;
    let frames = sr as usize;
    let inter: Vec<f32> = (0..frames)
        .flat_map(|k| (0..6).map(move |c| (0.2 * (std::f64::consts::TAU * (200.0 + 100.0 * c as f64) * k as f64 / 96_000.0).sin()) as f32))
        .collect();
    let mut meta = weavecraft_media::sfx::Metadata::now("Room bed", weavecraft_media::sfx::Category::new("Ambience", "Room"));
    meta.description = "A test bed".into();
    let marks = [wide_wav::Marker { frame: 48_000, name: "Half".into() }];
    let bytes = wide_wav::write(&inter, 6, sr, craft_audio::pcm_export::SampleFormat::Float32, &marks, Some(&meta)).unwrap();
    std::fs::write(dir.join("bed.wav"), bytes).unwrap();
    let mut h = harness();
    h.state_mut().wide.path = dir.join("bed.wav").display().to_string();
    h.run();
    h.get_by_label("Open File").click();
    h.run();
    assert_eq!(h.state().spectral.sample_rate, sr, "{}", h.state().status);
    assert_eq!(h.state().wide.src.as_ref().map(|s| (s.channels.len(), s.markers.len(), s.title.clone())), Some((6, 1, "Room bed".to_string())));
    // pick the centre channel from the menu and turn it down
    h.get_by_label("Channel").click();
    h.run();
    h.get_by_label("C").click();
    h.run();
    assert_eq!(h.state().wide.channel, 2);
    h.state_mut().spectral.select(weavecraft_nodes::analysis::select::Selection::new(0.0, 1.0, 0.0, 48_000.0));
    h.state_mut().spectral.mods.choose("gain");
    h.state_mut().spectral.mods.values.insert("gain".into(), -20.0);
    h.state_mut().spectral.apply().unwrap();
    h.state_mut().wide.marker_name = "Edit".into();
    h.get_by_label("Add Marker").click();
    h.run();
    h.state_mut().wide.out_path = dir.join("out.wav").display().to_string();
    h.get_by_label("Write File").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    let back = wide_wav::read(&std::fs::read(dir.join("out.wav")).expect("written"), Some("wav")).unwrap();
    assert_eq!((back.channels, back.sample_rate, back.frames()), (6, sr, frames));
    assert_eq!(back.markers.len(), 2);
    assert_eq!(back.info.get("INAM").map(String::as_str), Some("Room bed"));
    let rms = |c: usize| (back.samples.iter().skip(c).step_by(6).map(|v| f64::from(v * v)).sum::<f64>() / frames as f64).sqrt();
    assert!(rms(2) < 0.2 * rms(0), "only the centre was turned down: {} against {}", rms(2), rms(0));
    assert!((rms(0) - 0.2 / 2f64.sqrt()).abs() < 0.01, "the left channel is as it was");
    let _ = std::fs::remove_dir_all(dir);
}
