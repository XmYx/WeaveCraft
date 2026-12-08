//! UI tests for the live performance pass (parity pass 3): parameter modes in the Inspector,
//! two-way binds and the Channels panel. Keys are pressed as keys; the accessibility check is on.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_engine::Command;
use weavecraft_graph::{LinkSource, NodeId};

use crate::Cli;
use crate::app::WeaveApp;
use crate::dock::Pane;

fn harness(app: WeaveApp) -> Harness<'static, WeaveApp> {
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn app_with(panel: Pane) -> WeaveApp {
    WeaveApp::with_context(&egui::Context::default(), Cli { panel: Some(panel), ..Cli::default() })
}

fn param(h: &Harness<'static, WeaveApp>, id: NodeId, key: &str) -> f64 {
    h.state().session.document().graph.node(id).and_then(|n| n.params.get(key).copied()).unwrap_or(f64::NAN)
}

fn press(h: &mut Harness<'static, WeaveApp>, key: Key) {
    h.key_press(key);
    h.run();
}

/// Focuses the text field labelled `label` and types `text` into it.
fn type_into(h: &mut Harness<'static, WeaveApp>, label: &str, text: &str) {
    h.get_all_by_label(label).find(|n| n.accesskit_node().role() == Role::TextInput).expect("a text field").focus();
    h.run();
    h.get_all_by_label(label).find(|n| n.accesskit_node().role() == Role::TextInput).expect("a text field").type_text(text);
    h.run();
}

#[test]
fn a_parameter_mode_is_picked_by_keyboard_and_its_expression_typed_as_undo_steps() {
    let mut app = app_with(Pane::Inspector);
    app.add_node("audio.osc");
    let id = app.selected.unwrap_or(NodeId(0));
    let mut h = harness(app);
    // the frequency is the oscillator's first number, so its mode button comes first
    let mode = h.get_all_by_label("Constant").next().expect("a mode button on each parameter");
    assert_eq!(mode.accesskit_node().role(), Role::Button);
    mode.focus();
    h.run();
    press(&mut h, Key::Space);
    // the open menu is the topmost layer, so its item is the last one listed
    h.get_all_by_label("Expression").rfind(|n| n.accesskit_node().role() == Role::Button).expect("the menu's Expression item").click();
    h.run();
    let expr = |h: &Harness<'static, WeaveApp>| match h.state().session.document().extras.link(id, "freq").map(|l| l.source.clone()) {
        Some(LinkSource::Expr { expr }) => expr,
        other => panic!("not an expression: {other:?}"),
    };
    assert_eq!(expr(&h), "base");
    type_into(&mut h, "Expression", " * 2");
    press(&mut h, Key::Enter);
    assert_eq!(expr(&h), "base * 2", "leaving the field sets the expression");
    h.state_mut().undo();
    assert_eq!(expr(&h), "base", "the typed expression is one undo step");
    h.state_mut().runner.run_for(0.05);
    assert!(h.state().runner.param(id, "freq").is_some_and(|f| f > 1.0));
}

#[test]
fn a_bound_parameter_moves_its_partner_from_the_keyboard_and_unbinds_by_its_button() {
    let mut app = app_with(Pane::Inspector);
    app.add_node("audio.osc");
    let b = app.selected.unwrap_or(NodeId(0));
    app.add_node("audio.osc");
    let a = app.selected.unwrap_or(NodeId(0));
    let p = |key: &str| weavecraft_nodes::def("audio.osc").and_then(|d| d.params.iter().find(|p| p.key == key)).cloned().unwrap();
    app.apply(Command::SetBind { bind: crate::param_modes::range_bind(a, &p("amp"), b, &p("fm_depth")) });
    let mut h = harness(app);
    assert!(h.query_all_by_label("Bound").next().is_some(), "the mode button says it is bound");
    let level = h.get_all_by_label("Level").find(|n| n.accesskit_node().role() == Role::Slider).expect("the level slider");
    level.focus();
    h.run();
    press(&mut h, Key::ArrowRight);
    let amp = param(&h, a, "amp");
    assert!(amp > 0.5, "the arrow moved the level up ({amp})");
    assert!((param(&h, b, "fm_depth") - amp * 5000.0).abs() < 1e-6, "the bound depth moved range onto range");
    let unbind = h.get_by_label("Unbind");
    unbind.focus();
    h.run();
    press(&mut h, Key::Space);
    assert!(h.state().session.document().extras.binds.is_empty());
    assert!(h.query_all_by_label("Bound").next().is_none());
}

#[test]
fn channels_are_added_bound_to_midi_and_recalled_from_presets_by_keyboard() {
    let mut h = harness(app_with(Pane::Channels));
    type_into(&mut h, "New channel", "Energy");
    press(&mut h, Key::Enter);
    assert!(h.state().session.document().extras.channel("Energy").is_some(), "Enter added the channel");
    // learning needs a MIDI input, and says so
    let learn = h.get_by_label("Learn MIDI");
    learn.focus();
    h.run();
    press(&mut h, Key::Space);
    assert!(h.state().status.contains("Start a MIDI input"), "{}", h.state().status);
    let (input, mut feed) = weavecraft_rt_io::MidiIn::detached("test keys");
    h.state_mut().audio.midi.input = Some(input);
    h.state_mut().audio.midi.on = true;
    h.state_mut().learn_channel_midi("Energy");
    feed.feed(&[0xB0, 21, 64]);
    h.state_mut().check_midi();
    h.run();
    assert_eq!(h.state().session.document().extras.channel("Energy").and_then(|c| c.midi), Some([1, 21]));
    assert!(h.query_all_by_label("MIDI controller 21 on channel 1").next().is_some());
    // a preset keeps the value and a recall brings it back
    h.state_mut().apply(Command::SetChannel { name: "Energy".into(), value: 0.75, seconds: 0.0 });
    type_into(&mut h, "Preset", "Peak");
    let save = h.get_by_label("Save Preset");
    save.focus();
    h.run();
    press(&mut h, Key::Space);
    h.state_mut().apply(Command::SetChannel { name: "Energy".into(), value: 0.1, seconds: 0.0 });
    h.run();
    let recall = h.get_by_label("Recall");
    recall.focus();
    h.run();
    press(&mut h, Key::Space);
    assert_eq!(h.state().session.document().extras.channel("Energy").map(|c| c.value), Some(0.75));
}

#[test]
fn a_parameter_follows_an_audio_band_picked_from_its_mode_menu() {
    let mut app = app_with(Pane::Inspector);
    app.add_node("audio.osc");
    let id = app.selected.unwrap_or(NodeId(0));
    let mut h = harness(app);
    h.get_all_by_label("Constant").next().expect("a mode button").click();
    h.run();
    h.get_by_label("Follow").click();
    h.run();
    h.get_by_label("An audio band").click();
    h.run();
    h.get_by_label("Band around 1 kHz").click();
    h.run();
    let link = h.state().session.document().extras.link(id, "freq").cloned().expect("linked");
    assert_eq!(link.source, LinkSource::Band { band: 4 });
    assert!(h.query_all_by_label("Linked").next().is_some());
    assert!(h.query_all_by_label("Replace").next().is_some(), "the link's own settings show under the slider");
}

fn freq(h: &Harness<'static, WeaveApp>, id: NodeId) -> f64 {
    param(h, id, "freq")
}

#[test]
fn the_cue_list_saves_the_state_and_goes_and_backs_by_keys() {
    let mut app = app_with(Pane::Cues);
    app.add_node("audio.osc");
    let id = app.selected.unwrap_or(NodeId(0));
    app.apply(Command::SetParam { id, key: "freq".into(), value: Some(220.0) });
    app.apply(Command::SaveSnapshot { name: "low".into() });
    app.apply(Command::SetParam { id, key: "freq".into(), value: Some(880.0) });
    let mut h = harness(app);
    let save = h.get_by_label("Save State as Cue");
    save.focus();
    h.run();
    press(&mut h, Key::Space);
    assert_eq!(h.state().session.document().extras.cues.len(), 1, "Space saved the state as a cue");
    // a second cue from the form: its snapshot picked, its name typed, Enter adds it
    h.state_mut().ui.cues.snapshot = Some("low".into());
    type_into(&mut h, "New cue", "Low");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().session.document().extras.cues.len(), 2, "Enter added the cue");
    // F6 moves the keys to the Cues panel; with nothing focused, G goes and B goes back
    for _ in 0..Pane::ALL.len() {
        if h.state().key_pane() == Pane::Cues {
            break;
        }
        press(&mut h, Key::F6);
    }
    assert_eq!(h.state().key_pane(), Pane::Cues, "F6 reaches the Cues panel");
    press(&mut h, Key::G);
    assert_eq!(h.state().session.document().extras.cue_at, Some(0));
    press(&mut h, Key::G);
    assert_eq!(h.state().session.document().extras.cue_at, Some(1));
    assert_eq!(freq(&h, id), 220.0, "the second cue recalled the low snapshot");
    assert!(h.query_all_by_label_contains("End of the list").next().is_some());
    press(&mut h, Key::B);
    assert_eq!(freq(&h, id), 880.0, "back to the first cue");
    h.state_mut().undo();
    assert_eq!(h.state().session.document().extras.cue_at, Some(1), "a go is one undo step");
}

#[test]
fn a_recall_with_a_fade_glides_and_a_cue_follows_on_by_itself() {
    let mut app = app_with(Pane::Morph);
    app.add_node("audio.osc");
    let id = app.selected.unwrap_or(NodeId(0));
    app.apply(Command::SetParam { id, key: "freq".into(), value: Some(200.0) });
    app.apply(Command::SaveSnapshot { name: "low".into() });
    app.apply(Command::SetParam { id, key: "freq".into(), value: Some(1000.0) });
    app.apply(Command::SaveSnapshot { name: "high".into() });
    app.ui.snapshot_fade = 2.0;
    let mut h = harness(app);
    let recall = h.get_by_label("Recall low");
    recall.focus();
    h.run();
    press(&mut h, Key::Space);
    assert_eq!(freq(&h, id), 200.0, "the document holds the target at once");
    h.state_mut().runner.run_for(1.0);
    let mid = h.state().runner.param(id, "freq").unwrap_or(f64::NAN);
    assert!(mid > 200.0 && mid < 1000.0, "the running graph is on its way: {mid}");
    h.state_mut().runner.run_for(1.5);
    assert_eq!(h.state().runner.param(id, "freq"), Some(200.0));
    // a cue that follows on: its time up while playing, the next cue goes
    let app = h.state_mut();
    app.apply(Command::SetCue {
        index: None,
        cue: weavecraft_graph::Cue { name: "A".into(), snapshot: Some("high".into()), follow: Some(0.5), ..Default::default() },
    });
    app.apply(Command::SetCue { index: None, cue: weavecraft_graph::Cue { name: "B".into(), snapshot: Some("low".into()), ..Default::default() } });
    app.playing = true;
    crate::cue_list::go(app, 0);
    crate::cue_list::follow(app);
    assert_eq!(app.session.document().extras.cue_at, Some(0), "not yet");
    app.runner.run_for(0.6);
    crate::cue_list::follow(app);
    assert_eq!(app.session.document().extras.cue_at, Some(1), "the follow time passed and the next cue went");
}

fn wire(app: &mut WeaveApp, a: NodeId, ap: u16, b: NodeId, bp: u16) {
    use weavecraft_graph::{Edge, Socket};
    app.apply(Command::Connect { edge: Edge { from: Socket { node: a, port: ap }, to: Socket { node: b, port: bp } } });
}

#[test]
fn a_clip_deck_hands_over_by_its_follow_action_and_an_ab_crossfader_moves_by_keys() {
    let mut app = app_with(Pane::Perform);
    let add = |app: &mut WeaveApp, kind: &str| {
        app.add_node(kind);
        app.selected.unwrap_or(NodeId(0))
    };
    let red = add(&mut app, "texture.solid");
    let blue = add(&mut app, "texture.solid");
    let deck = add(&mut app, "texture.clip_deck");
    wire(&mut app, red, 0, deck, 0);
    wire(&mut app, blue, 0, deck, 1);
    for (key, v) in [("clip", 1.0), ("quantise", 0.0), ("follow", 3.0), ("follow_bars", 1.0), ("transition", 1.0)] {
        app.apply(Command::SetParam { id: deck, key: key.into(), value: Some(v) });
    }
    let playing = |app: &WeaveApp| app.runner.output(deck, 1).and_then(|v| v.control());
    app.runner.run_for(0.5);
    assert_eq!(playing(&app), Some(1.0));
    // one bar of four beats at the document's tempo, then "next clip" hands over by itself
    let bar = 4.0 * 60.0 / app.session.document().transport.bpm;
    app.runner.run_for(bar);
    assert_eq!(playing(&app), Some(2.0), "the follow action launched clip 2");
    // a Crossfader on the Perform panel is an A/B fader the keys move
    let xf = add(&mut app, "texture.xfade");
    app.apply(Command::AddPerformControl { control: crate::perform::param_control(xf, "position") });
    let mut h = harness(app);
    let fader = h.get_all_by_label_contains("perform control").find(|n| n.accesskit_node().role() == Role::Slider).expect("the crossfader");
    fader.focus();
    h.run();
    press(&mut h, Key::End);
    assert_eq!(param(&h, xf, "position"), 1.0, "End puts it on B");
    press(&mut h, Key::Home);
    assert_eq!(param(&h, xf, "position"), 0.0, "Home puts it on A");
}

#[test]
fn the_app_serves_its_document_to_a_web_remote_and_applies_what_it_sends() {
    use std::io::{Read, Write};
    let mut app = app_with(Pane::Remote);
    (app.ui.remote.port, app.ui.remote.osc_port) = (0, 0);
    app.apply(Command::SetChannel { name: "Energy".into(), value: 0.1, seconds: 0.0 });
    let mut h = harness(app);
    let serve = h.get_by_label("Serve remote control");
    serve.focus();
    h.run();
    press(&mut h, Key::Space);
    let addr = h.state().ui.remote.host.as_ref().map(|s| s.http).unwrap_or_else(|| panic!("serving: {}", h.state().status));
    assert!(crate::remote_host::remote_url(h.state()).is_some_and(|u| u.ends_with("/remote")));
    let ask = |raw: String| {
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        c.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        out
    };
    let page = ask("GET /remote HTTP/1.1\r\n\r\n".into());
    assert!(page.contains("text/html") && page.contains("Energy"), "{page}");
    let body = "path=%2Fchannel%2FEnergy&value=0.6";
    let sent = ask(format!("POST /remote/set HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
    assert!(sent.starts_with("HTTP/1.1 303"), "{sent}");
    let energy = |h: &Harness<'static, WeaveApp>| h.state().session.document().extras.channel("Energy").map(|c| c.value);
    for _ in 0..200 {
        h.run();
        if energy(&h) == Some(0.6) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(energy(&h), Some(0.6), "the window applied what the remote sent");
    h.state_mut().undo();
    assert_eq!(energy(&h), Some(0.1), "as one undo step");
    // the next page shows the window's document as it is now
    for _ in 0..3 {
        h.run();
    }
    assert!(ask("GET /channel/Energy HTTP/1.1\r\n\r\n".into()).contains("[0.1]"));
    let serve = h.get_by_label("Serve remote control");
    serve.focus();
    h.run();
    press(&mut h, Key::Space);
    assert!(h.state().ui.remote.host.is_none(), "Space again stops it");
}

#[test]
fn show_flow_animates_the_wires_by_key_and_lazy_evaluation_idles_what_is_not_seen() {
    let app =
        WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("synth".into()), play: true, panel: Some(Pane::Monitor), ..Cli::default() });
    // a playing app repaints every frame, so this test steps frames instead of waiting to settle
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run_steps(4);
    assert!(!h.state().ui.debug.flow);
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::W);
    h.run_steps(4);
    assert!(h.state().ui.debug.flow, "Shift+W shows the flow on the wires");
    for _ in 0..4 {
        h.step();
    }
    // a node nothing reads, then lazy evaluation switched on from the Monitor by keyboard
    h.state_mut().add_node("texture.noise");
    let stray = h.state().selected.unwrap_or(NodeId(0));
    h.state_mut().selected = None;
    h.run_steps(4);
    let lazy = h.get_by_label("Compute only what is seen");
    lazy.focus();
    h.run_steps(4);
    h.key_press(Key::Space);
    h.run_steps(4);
    assert!(h.state().session.document().extras.lazy, "Space switched it on, saved with the document");
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().runner.is_idle(stray), "the stray noise feeds nothing shown");
    assert!(h.query_all_by_label_contains("nodes idle").next().is_some());
    // selecting it shows it, so it runs again
    h.state_mut().selected = Some(stray);
    h.step();
    h.step();
    assert!(!h.state().runner.is_idle(stray));
    h.state_mut().undo();
    assert!(!h.state().session.document().extras.lazy, "one undo step");
}

#[test]
fn a_module_shows_its_panel_is_saved_as_a_component_and_comes_back_from_the_palette_and_a_package() {
    let root = std::env::temp_dir().join(format!("weavecraft-ui-lib-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut app = app_with(Pane::Inspector);
    app.ui.library.root = Some(root.clone());
    app.add_node("control.lfo");
    let lfo = app.selected.unwrap_or(NodeId(0));
    let module = match app.apply(Command::CollapseToSubgraph { nodes: vec![lfo], name: "Wobble".into() }) {
        Some(weavecraft_engine::Applied::Node(id)) => id,
        other => panic!("{other:?}"),
    };
    app.selected = Some(module);
    let mut h = harness(app);
    // expose an inner parameter on the module's panel
    h.get_by_label("Expose").click();
    h.run();
    let item = h.get_all_by_label_contains(" · ").find(|n| n.accesskit_node().role() == Role::Button).expect("an inner parameter to expose");
    item.click();
    h.run();
    assert!(h.state().session.document().extras.panels.iter().any(|p| p.node == module && !p.params.is_empty()), "the module has a panel");
    assert!(h.get_all_by_label_contains("Hide").next().is_some(), "its parameter shows in the Inspector");
    let save = h.get_by_label("Save as Component");
    save.focus();
    h.run();
    press(&mut h, Key::Space);
    let file = root.join("components").join("Wobble.weavecomp");
    assert!(file.is_file(), "{}", h.state().status);
    // the palette lists it and Insert puts a second copy in, with its panel
    crate::library::insert(h.state_mut(), &file);
    let doc = h.state().session.document();
    assert_eq!(doc.graph.nodes().filter(|n| n.subgraph.is_some()).count(), 2);
    assert_eq!(doc.extras.panels.len(), 2, "the copy brought its own panel");
    // a package folder installs into the library and is listed in the palette
    let pkg = root.join("incoming");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("package.json"), br#"{"name": "Wobbles", "version": "1.0"}"#).unwrap();
    std::fs::copy(&file, pkg.join("wobble.weavecomp")).unwrap();
    let mut app = app_with(Pane::Components);
    app.ui.library.root = Some(root.clone());
    let mut h = harness(app);
    type_into(&mut h, "Package folder", &pkg.display().to_string());
    let install = h.get_by_label("Install Package");
    install.focus();
    h.run();
    press(&mut h, Key::Space);
    h.run();
    assert!(h.state().ui.library.packages.iter().any(|m| m.name == "Wobbles"), "{}", h.state().status);
    assert!(h.query_all_by_label("Wobbles").next().is_some(), "the package heads its components");
    let insert = h.get_all_by_label("Insert").next().expect("an Insert button");
    insert.focus();
    h.run();
    press(&mut h, Key::Space);
    assert!(h.state().session.document().graph.nodes().any(|n| n.subgraph.is_some()), "Space inserted a component");
    h.get_by_label("Remove").click();
    h.run();
    h.get_by_label("Yes, Remove").click();
    h.run();
    h.run();
    assert!(!root.join("packages").join("Wobbles").exists(), "removed after asking: {}", h.state().status);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_tutorial_ticks_its_steps_off_as_they_are_done_and_the_guide_is_searchable() {
    let mut h = harness(app_with(Pane::Learn));
    let start = h.get_by_label("Start Tutorial Make a first sound");
    start.focus();
    h.run();
    press(&mut h, Key::Space);
    assert_eq!(h.state().ui.learn.tutorial, Some(0));
    assert!(h.query_all_by_label_contains("Now 1.").next().is_some(), "the first step is the one to do");
    let app = h.state_mut();
    app.add_node("audio.osc");
    let osc = app.selected.unwrap_or(NodeId(0));
    app.add_node("audio.out");
    let out = app.selected.unwrap_or(NodeId(0));
    wire(app, osc, 0, out, 0);
    h.run();
    assert!(h.query_all_by_label_contains("Now 4.").next().is_some(), "three steps done");
    // a playing app repaints every frame: step a few, then stop so the rest can settle
    h.state_mut().set_playing(true);
    h.run_steps(4);
    assert!(h.state().status.contains("finished"), "{}", h.state().status);
    h.state_mut().set_playing(false);
    h.run_steps(2);
    // the user guide, by section, found by the same search
    type_into(&mut h, "Search help", "cue list");
    assert!(h.query_all_by_label_contains("Guide: Cue List").next().is_some());
}

#[test]
fn the_control_app_shows_chosen_outputs_and_a_launcher_opens_the_document_as_one() {
    let mut app = app_with(Pane::Inspector);
    app.add_node("control.lfo");
    let lfo = app.selected.unwrap_or(NodeId(0));
    let mut h = harness(app);
    let in_app = h.get_all_by_label("In app").next().expect("the output's In app switch");
    in_app.focus();
    h.run();
    press(&mut h, Key::Space);
    assert_eq!(h.state().session.document().extras.app_outputs, vec![weavecraft_graph::AppOutput { node: lfo, port: 0 }]);
    h.state_mut().apply(Command::SetAppMode { on: true });
    h.state_mut().set_playing(true);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_all_by_label_contains("LFO").next().is_some(), "the chosen output shows beside the picture");
    // a launcher needs a saved document, and then sits beside it
    assert!(crate::perform::export_launcher(h.state()).is_err());
    let dir = std::env::temp_dir().join(format!("weavecraft-launcher-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let doc = dir.join("show.weave");
    h.state_mut().session.save(Some(doc.as_path())).unwrap();
    let launcher = crate::perform::export_launcher(h.state()).unwrap();
    let text = std::fs::read_to_string(&launcher).unwrap();
    assert!(text.contains("--app") && text.contains("show.weave"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
