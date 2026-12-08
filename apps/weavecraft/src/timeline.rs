//! The Timeline pane: the transport and what the run has done so far, drawn against time.
//!
//! The top row plays, stops and rewinds, shows the time (as time, bars and beats, or frames),
//! and sets the tempo (one undo step) with the frame and sample rates beside it. Under it a
//! ruler runs over two lanes kept while the engine plays: the level of the audio that was heard
//! and the engine's load, with a mark wherever audio dropped out. The playhead follows the run;
//! scroll to see more or less time, drag to look back.
//!
//! Clicking the ruler, or typing a time under **Go to (s)**, seeks: a later time runs the graph
//! on to it at full speed, an earlier one starts the run over and runs it up to that time (the
//! engine itself runs forward only). A seek stops after [`SEEK_BUDGET`] of work and says where it
//! got to, so a heavy graph never holds the window. Sound already playing on a device keeps its
//! own clock, as with Rewind. Clips and parameter lanes are a later phase (docs/ROADMAP.md); nothing here pretends to them.

use std::collections::VecDeque;

use egui::{Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;

use crate::actions::Action;
use crate::app::WeaveApp;

/// The longest a seek works before it stops and says how far it got.
pub const SEEK_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);
/// The latest time a seek goes to (an hour).
pub const MAX_SEEK: f64 = 3600.0;

/// Moves the run to `to` seconds: on from here when it is later, from the start when it is
/// earlier. Returns where the run got to; the status bar says so.
pub fn seek(app: &mut WeaveApp, to: f64) -> f64 {
    let to = if to.is_finite() { to.clamp(0.0, MAX_SEEK) } else { 0.0 };
    if to < app.runner.time() {
        app.rewind();
    }
    let started = std::time::Instant::now();
    while app.runner.time() + 1e-9 < to && started.elapsed() < SEEK_BUDGET {
        app.runner.step();
    }
    let now = app.runner.time();
    let t = app.session.document().transport;
    let display = app.ui.timeline.display;
    app.ui.timeline.follow = true;
    app.status = if now + 0.05 < to {
        tlf!(
            "Stopped seeking at {time}: the graph takes longer than {seconds} seconds to run that far",
            time = format(display, now, t.bpm, t.frame_rate),
            seconds = SEEK_BUDGET.as_secs()
        )
    } else {
        tlf!("Moved to {time}", time = format(display, now, t.bpm, t.frame_rate))
    };
    now
}

/// The most samples of the run kept (ten minutes at sixty a second).
const MAX_SAMPLES: usize = 36_000;
/// Samples closer together than this are not kept.
const MIN_GAP: f64 = 1.0 / 120.0;
/// The seconds the lanes may show.
pub const SPAN: std::ops::RangeInclusive<f64> = 1.0..=600.0;
const RULER_H: f32 = 18.0;

/// How the time is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeDisplay {
    #[default]
    Time,
    Beats,
    Frames,
}

impl TimeDisplay {
    pub const ALL: [TimeDisplay; 3] = [TimeDisplay::Time, TimeDisplay::Beats, TimeDisplay::Frames];

    pub fn label(self) -> &'static str {
        match self {
            TimeDisplay::Time => "Time",
            TimeDisplay::Beats => "Bars",
            TimeDisplay::Frames => "Frames",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            TimeDisplay::Time => "Minutes, seconds and hundredths",
            TimeDisplay::Beats => "Bars and beats at the document's tempo, four beats to the bar",
            TimeDisplay::Frames => "Frames at the document's frame rate",
        }
    }
}

/// `t` seconds written the chosen way.
pub fn format(display: TimeDisplay, t: f64, bpm: f64, fps: f64) -> String {
    let t = if t.is_finite() { t.max(0.0) } else { 0.0 };
    match display {
        TimeDisplay::Time => format!("{:02}:{:05.2}", (t / 60.0) as u64, t % 60.0),
        TimeDisplay::Beats => {
            let beats = t * bpm.max(1.0) / 60.0;
            format!("{}.{}", (beats / 4.0) as u64 + 1, (beats % 4.0) as u64 + 1)
        }
        TimeDisplay::Frames => format!("{}", (t * fps.max(1.0)) as u64),
    }
}

/// One moment of the run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: f64,
    /// The peak of the audio block that was heard, 0..1.
    pub peak: f32,
    /// The engine's load, 1 at the limit.
    pub load: f32,
    /// Audio dropped out since the sample before.
    pub dropped: bool,
}

/// What the pane keeps.
#[derive(Debug)]
pub struct TimelineUi {
    pub display: TimeDisplay,
    /// The seconds shown.
    pub span: f64,
    /// The view moves with the playhead.
    pub follow: bool,
    /// The first second shown while not following.
    pub start: f64,
    samples: VecDeque<Sample>,
    last_dropped: u64,
}

impl Default for TimelineUi {
    fn default() -> Self {
        TimelineUi { display: TimeDisplay::Time, span: 16.0, follow: true, start: 0.0, samples: VecDeque::new(), last_dropped: 0 }
    }
}

impl TimelineUi {
    /// Notes where the run is: `dropped` is the engine's count of dropouts so far.
    pub fn record(&mut self, t: f64, peak: f32, load: f32, dropped: u64) {
        if !t.is_finite() || self.samples.back().is_some_and(|s| t < s.t + MIN_GAP) {
            return;
        }
        let fin = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        self.samples.push_back(Sample { t, peak: fin(peak).min(1.0), load: fin(load), dropped: dropped > self.last_dropped });
        self.last_dropped = dropped;
        while self.samples.len() > MAX_SAMPLES {
            self.samples.pop_front();
        }
    }

    /// A new run: nothing has happened yet.
    pub fn clear(&mut self) {
        self.samples.clear();
        self.last_dropped = 0;
        self.start = 0.0;
    }

    pub fn samples(&self) -> &VecDeque<Sample> {
        &self.samples
    }

    /// The first second shown when the playhead is at `now`: while following, the playhead sits
    /// four fifths of the way across.
    pub fn view_start(&self, now: f64) -> f64 {
        if self.follow { (now - self.span * 0.8).max(0.0) } else { self.start.max(0.0) }
    }

    /// Shows `factor` times as much time, keeping the second at `anchor` (0 left, 1 right) in
    /// place.
    pub fn zoom(&mut self, factor: f64, anchor: f64, now: f64) {
        let start = self.view_start(now);
        let at = start + self.span * anchor.clamp(0.0, 1.0);
        let factor = if factor.is_finite() && factor > 0.0 { factor } else { 1.0 };
        self.span = (self.span * factor).clamp(*SPAN.start(), *SPAN.end());
        self.start = (at - self.span * anchor.clamp(0.0, 1.0)).max(0.0);
    }
}

/// A step between ruler marks that keeps labels at least `min_px` apart.
fn ruler_step(display: TimeDisplay, span: f64, width: f32, min_px: f32, bpm: f64) -> f64 {
    let per_px = span / f64::from(width.max(1.0));
    let least = per_px * f64::from(min_px);
    let beat = 60.0 / bpm.max(1.0);
    let steps: Vec<f64> = match display {
        TimeDisplay::Beats => [1.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0, 1024.0].iter().map(|b| b * beat).collect(),
        _ => vec![0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0],
    };
    steps.iter().copied().find(|s| *s >= least).unwrap_or_else(|| steps.last().copied().unwrap_or(1.0))
}

/// The pane.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    controls(app, ui);
    ui.add_space(4.0);
    lanes(app, ui);
}

fn controls(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let t = app.session.document().transport;
    let now = app.runner.time();
    let mut apply = None;
    let mut seek_to = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        crate::toolbar::action_button(app, ui, "timeline-rewind", Action::Rewind);
        crate::toolbar::action_button(app, ui, "timeline-play", Action::PlayStop);
        let clock = format(app.ui.timeline.display, now, t.bpm, t.frame_rate);
        ui.label(egui::RichText::new(clock).monospace().size(16.0).color(pal.text));
        // a typed time seeks on Enter or when the field is left
        let mem = ui.scope_id().with("weavecraft-timeline-goto");
        let mut goto = ui.data(|d| d.get_temp::<f64>(mem)).unwrap_or(now);
        let name = ui.label(tl!("Go to (s)")).id;
        let field = ui
            .add(egui::DragValue::new(&mut goto).range(0.0..=MAX_SEEK).speed(0.1).max_decimals(2))
            .labelled_by(name)
            .on_hover_text(tl!("Moves the run to this time: later runs on, earlier starts over and runs up to it"));
        if field.drag_stopped() || field.lost_focus() {
            ui.data_mut(|d| d.remove::<f64>(mem));
            if (goto - now).abs() > 1e-6 {
                seek_to = Some(goto);
            }
        } else if field.dragged() || field.has_focus() || field.changed() {
            ui.data_mut(|d| d.insert_temp(mem, goto));
        }
        crate::toolbar::rule(ui);
        for d in TimeDisplay::ALL {
            if ui.selectable_label(app.ui.timeline.display == d, tl!(d.label())).on_hover_text(tl!(d.about())).clicked() {
                app.ui.timeline.display = d;
            }
        }
        crate::toolbar::rule(ui);
        // the tempo being dragged or typed lives in egui's memory; letting go is one undo step
        let mem = ui.scope_id().with("weavecraft-timeline-bpm");
        let mut bpm = ui.data(|d| d.get_temp::<f64>(mem)).unwrap_or(t.bpm);
        let name = ui.label(tl!("BPM")).id;
        let field = ui.add(egui::DragValue::new(&mut bpm).range(20.0..=999.0).speed(0.25).max_decimals(1)).labelled_by(name);
        if field.drag_stopped() || field.lost_focus() {
            ui.data_mut(|d| d.remove::<f64>(mem));
            if (bpm - t.bpm).abs() > 1e-9 {
                apply = Some(Command::SetTransport { transport: weavecraft_graph::Transport { bpm, ..t } });
            }
        } else if field.dragged() || field.has_focus() || field.changed() {
            ui.data_mut(|d| d.insert_temp(mem, bpm));
        }
        ui.label(egui::RichText::new(tlf!("{fps} fps · {rate} Hz", fps = t.frame_rate, rate = t.sample_rate)).color(pal.weak));
        crate::toolbar::rule(ui);
        let follow = app.ui.timeline.follow;
        if crate::toolbar::icon_toggle(ui, "timeline-follow", "target", tl!("Follow Playhead"), tl!("The view moves with the run"), follow) {
            app.ui.timeline.follow = !follow;
            app.ui.timeline.start = app.ui.timeline.view_start(now);
        }
        if crate::toolbar::icon_button(ui, "timeline-less", "zoom_in", tl!("Show Less Time"), tl!("Show Less Time")) {
            app.ui.timeline.zoom(0.5, 0.8, now);
        }
        if crate::toolbar::icon_button(ui, "timeline-more", "zoom_out", tl!("Show More Time"), tl!("Show More Time")) {
            app.ui.timeline.zoom(2.0, 0.8, now);
        }
        let warnings = app.runner.warnings().len();
        if warnings > 0 {
            ui.label(egui::RichText::new(tlf!("{count} warnings", count = warnings)).color(pal.warn)).on_hover_text(app.runner.warnings().join("\n"));
        }
    });
    if let Some(cmd) = apply {
        app.apply(cmd);
    }
    if let Some(to) = seek_to {
        seek(app, to);
    }
}

/// The ruler and the lanes of the run.
fn lanes(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let t = app.session.document().transport;
    let now = app.runner.time();
    let display = app.ui.timeline.display;
    let size = vec2(ui.available_width().max(80.0), ui.available_height().max(64.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let tl_state = &mut app.ui.timeline;
    // scroll shows more or less time around the pointer; a drag looks back and lets go of the playhead
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            let anchor = ui.ctx().pointer_hover_pos().map_or(0.8, |p| f64::from((p.x - rect.left()) / rect.width().max(1.0)));
            tl_state.zoom(f64::from(1.0 - scroll * 0.002).clamp(0.5, 2.0), anchor, now);
        }
    }
    if resp.dragged() {
        let start = tl_state.view_start(now);
        tl_state.follow = false;
        tl_state.start = (start - f64::from(resp.drag_delta().x / rect.width().max(1.0)) * tl_state.span).max(0.0);
    }
    if resp.double_clicked() {
        tl_state.follow = true;
    }
    let (start, span) = (tl_state.view_start(now), tl_state.span);
    // a click on the ruler seeks to the time under it
    let seek_to = resp
        .clicked()
        .then(|| resp.interact_pointer_pos())
        .flatten()
        .filter(|p| p.y <= rect.top() + RULER_H)
        .map(|p| start + f64::from((p.x - rect.left()) / rect.width().max(1.0)) * span);
    let end = start + span;
    let x_of = |s: f64| rect.left() + ((s - start) / span) as f32 * rect.width();
    let label = tlf!("Timeline at {time}, showing {seconds} seconds", time = format(display, now, t.bpm, t.frame_rate), seconds = format!("{span:.0}"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label.clone()));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.sunken);
    let ruler = Rect::from_min_size(rect.min, vec2(rect.width(), RULER_H));
    painter.rect_filled(ruler, egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, pal.raised);
    let small = egui::TextStyle::Small.resolve(ui.style());
    // ruler marks, each with its time; the lanes get a faint line under every mark
    let step = ruler_step(display, span, rect.width(), 72.0, t.bpm);
    let mut mark = (start / step).floor() * step;
    let mut marks = 0;
    while mark <= end && marks < 400 {
        if mark >= start {
            let x = x_of(mark);
            painter.line_segment([pos2(x, ruler.bottom() - 5.0), pos2(x, ruler.bottom())], Stroke::new(1.0, pal.weak));
            painter.line_segment([pos2(x, ruler.bottom()), pos2(x, rect.bottom())], Stroke::new(1.0, pal.line.gamma_multiply(0.6)));
            painter.text(pos2(x + 3.0, ruler.center().y), egui::Align2::LEFT_CENTER, format(display, mark, t.bpm, t.frame_rate), small.clone(), pal.weak);
        }
        mark += step;
        marks += 1;
    }
    // two lanes: the level on top, the load under it
    let body = Rect::from_min_max(pos2(rect.left(), ruler.bottom() + 2.0), rect.max);
    let half = body.height() * 0.5;
    let level_lane = Rect::from_min_size(body.min, vec2(body.width(), half - 1.0));
    let load_lane = Rect::from_min_max(pos2(body.left(), body.top() + half + 1.0), body.max);
    painter.line_segment([pos2(body.left(), body.top() + half), pos2(body.right(), body.top() + half)], Stroke::new(1.0, pal.line));
    painter.text(level_lane.left_top() + vec2(6.0, 3.0), egui::Align2::LEFT_TOP, tl!("Level"), small.clone(), pal.weak);
    painter.text(load_lane.left_top() + vec2(6.0, 3.0), egui::Align2::LEFT_TOP, tl!("Engine load"), small.clone(), pal.weak);
    // the samples in view, the loudest and the heaviest per pixel column
    let cols = (rect.width().max(1.0) as usize).min(4096);
    let mut peaks = vec![0.0f32; cols];
    let mut loads: Vec<Option<f32>> = vec![None; cols];
    let mut drops: Vec<f64> = Vec::new();
    let mut hover: Option<Sample> = None;
    let hover_t = resp.hover_pos().map(|p| start + f64::from((p.x - rect.left()) / rect.width().max(1.0)) * span);
    for s in tl_state.samples().iter().filter(|s| s.t >= start && s.t <= end) {
        let col = ((((s.t - start) / span) * cols as f64) as usize).min(cols - 1);
        if let Some(p) = peaks.get_mut(col) {
            *p = p.max(s.peak);
        }
        if let Some(l) = loads.get_mut(col) {
            *l = Some(l.map_or(s.load, |v| v.max(s.load)));
        }
        if s.dropped && drops.len() < 512 {
            drops.push(s.t);
        }
        if hover_t.is_some_and(|h| s.t <= h) {
            hover = Some(*s);
        }
    }
    let col_x = |c: usize| rect.left() + (c as f32 + 0.5) / cols as f32 * rect.width();
    for (c, p) in peaks.iter().enumerate().filter(|(_, p)| **p > 0.0) {
        let x = col_x(c);
        let h = p * (level_lane.height() - 16.0).max(1.0);
        painter.line_segment([pos2(x, level_lane.bottom()), pos2(x, level_lane.bottom() - h)], Stroke::new(1.0, pal.accent));
    }
    // load: a line with the limit drawn across the lane
    let top = 1.25f32;
    let load_y = |v: f32| load_lane.bottom() - (v / top).clamp(0.0, 1.0) * (load_lane.height() - 16.0).max(1.0);
    painter.line_segment([pos2(load_lane.left(), load_y(1.0)), pos2(load_lane.right(), load_y(1.0))], Stroke::new(1.0, pal.warn.gamma_multiply(0.6)));
    // samples are sparser than pixel columns when little time is shown, so the line runs across
    // empty columns and breaks only where half a second went unrecorded
    let gap = (((0.5 / span) * cols as f64).ceil() as usize).max(4);
    let mut run: Vec<egui::Pos2> = Vec::new();
    let mut last: Option<usize> = None;
    for (c, v) in loads.iter().enumerate().filter_map(|(c, l)| l.map(|v| (c, v))) {
        if last.is_some_and(|p| c - p > gap) {
            if run.len() > 1 {
                painter.add(egui::Shape::line(std::mem::take(&mut run), Stroke::new(1.5, pal.text)));
            }
            run.clear();
        }
        run.push(pos2(col_x(c), load_y(v)));
        last = Some(c);
    }
    if run.len() > 1 {
        painter.add(egui::Shape::line(run, Stroke::new(1.5, pal.text)));
    }
    // dropouts: a mark with a cross in it, so colour is not the only sign
    for d in drops {
        let x = x_of(d);
        painter.line_segment([pos2(x, ruler.bottom()), pos2(x, rect.bottom())], Stroke::new(1.0, pal.bad));
        painter.text(pos2(x, ruler.bottom() + 8.0), egui::Align2::CENTER_CENTER, "×", small.clone(), pal.bad);
    }
    // the playhead
    if now >= start && now <= end {
        let x = x_of(now);
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.5, pal.accent));
        painter.add(egui::Shape::convex_polygon(
            vec![pos2(x - 5.0, rect.top()), pos2(x + 5.0, rect.top()), pos2(x, rect.top() + 7.0)],
            pal.accent,
            Stroke::NONE,
        ));
    }
    if tl_state.samples().is_empty() {
        let hint = tl!("Press Play: the level, the engine load and any dropouts of the run are drawn here.");
        painter.text(body.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
    }
    // what was happening under the pointer
    if let (Some(h), Some(s)) = (hover_t, hover) {
        let text = tlf!(
            "{time} · level {level} · load {load}%",
            time = format(display, h, t.bpm, t.frame_rate),
            level = format!("{:.2}", s.peak),
            load = format!("{:.0}", s.load * 100.0)
        );
        painter.text(rect.right_top() + vec2(-8.0, RULER_H + 4.0), egui::Align2::RIGHT_TOP, text, small, pal.text);
    }
    resp.on_hover_text(tl!(
        "Scroll for more or less time, drag to look back, double-click to follow the playhead again. Click the ruler to move the run to that time."
    ));
    if let Some(to) = seek_to {
        seek(app, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_written_three_ways_and_hostile_values_are_safe() {
        assert_eq!(format(TimeDisplay::Time, 62.5, 120.0, 60.0), "01:02.50");
        // 120 BPM: two beats a second, so 4.5 s is beat 10: bar 3, beat 2
        assert_eq!(format(TimeDisplay::Beats, 4.5, 120.0, 60.0), "3.2");
        assert_eq!(format(TimeDisplay::Frames, 2.0, 120.0, 24.0), "48");
        for bad in [f64::NAN, f64::INFINITY, -5.0] {
            for d in TimeDisplay::ALL {
                assert!(!format(d, bad, 0.0, 0.0).is_empty());
            }
        }
    }

    #[test]
    fn the_run_is_kept_bounded_and_in_order() {
        let mut tl = TimelineUi::default();
        for k in 0..(MAX_SAMPLES + 500) {
            tl.record(k as f64 * 0.02, 0.5, 0.25, 0);
        }
        assert_eq!(tl.samples().len(), MAX_SAMPLES);
        let before = tl.samples().len();
        // a sample too close to the last, or not a time at all, is not kept
        let last = tl.samples().back().map(|s| s.t).unwrap();
        tl.record(last + 0.0001, 1.0, 1.0, 0);
        tl.record(f64::NAN, 1.0, 1.0, 0);
        assert_eq!(tl.samples().len(), before);
        tl.record(last + 1.0, f32::NAN, f32::INFINITY, 3);
        let s = *tl.samples().back().unwrap();
        assert!(s.dropped, "the dropout count rose");
        assert_eq!(s.peak, 0.0);
        tl.clear();
        assert!(tl.samples().is_empty());
    }

    #[test]
    fn the_view_follows_the_playhead_until_it_is_let_go() {
        let mut tl = TimelineUi::default();
        assert_eq!(tl.view_start(2.0), 0.0, "nothing before zero");
        let s = tl.view_start(100.0);
        assert!(s < 100.0 && s + tl.span > 100.0, "the playhead is in view");
        tl.follow = false;
        tl.start = 5.0;
        assert_eq!(tl.view_start(100.0), 5.0);
    }

    #[test]
    fn zooming_stays_in_range_and_keeps_the_anchor() {
        let mut tl = TimelineUi { follow: false, start: 10.0, span: 20.0, ..TimelineUi::default() };
        tl.zoom(0.5, 0.5, 0.0);
        assert!((tl.span - 10.0).abs() < 1e-9);
        assert!((tl.start + tl.span * 0.5 - 20.0).abs() < 1e-9, "the middle second stays in the middle");
        for f in [0.0, -1.0, f64::NAN, 1e9, 1e-9] {
            tl.zoom(f, 0.5, 0.0);
            assert!(SPAN.contains(&tl.span), "{f}: {}", tl.span);
            assert!(tl.start >= 0.0);
        }
    }

    #[test]
    fn ruler_marks_never_crowd() {
        for display in TimeDisplay::ALL {
            for span in [1.0, 16.0, 600.0] {
                let step = ruler_step(display, span, 800.0, 72.0, 120.0);
                let px = step / span * 800.0;
                assert!(px >= 71.9 || step >= 512.0, "{display:?} {span}: {px}");
            }
        }
    }
}
