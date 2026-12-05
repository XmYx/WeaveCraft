//! Lens by Zoom and Focus: distortion that changes with the lens's zoom and focus. A table of
//! coefficients measured at several focal lengths and focus distances gives the coefficients at
//! the current settings (from controls, a lens data feed or a curve), which drive the Lens
//! Distortion node's parameters through wires or parameter links.

use weavecraft_core::lens::Model;
use weavecraft_core::lens_auto::LensMap;
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, ctl, pv, set};

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.lens_map",
            "Lens by Zoom and Focus",
            Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Control },
            "Gives a lens's distortion at the current focal length and focus, blended from coefficients measured at several settings.",
            lens_map,
        )
        .i("focal", K::Control)
        .i("focus", K::Control)
        .o("k1", K::Control)
        .o("k2", K::Control)
        .o("k3", K::Control)
        .o("p1", K::Control)
        .o("p2", K::Control)
        .c("model", "Model", 0, &Model::NAMES)
        .p("focal", "Focal length (mm)", 35.0, 1.0, 2000.0)
        .p("focus", "Focus distance (m)", 3.0, 0.01, 100_000.0)
        .t("table", "Measurements: focal mm, focus m, k1, k2, k3, p1, p2 per line", "", true),
    );
}

struct Map {
    text: String,
    model: Model,
    map: LensMap,
    skipped: usize,
}

fn lens_map(_: &Setup) -> Box<dyn Processor> {
    Box::new(Map { text: String::new(), model: Model::BrownConrady, map: LensMap::default(), skipped: 0 })
}

impl Processor for Map {
    fn set_texts(&mut self, texts: &[String]) {
        self.text = texts.first().cloned().unwrap_or_default();
        (self.map, self.skipped) = LensMap::parse(&self.text, self.model);
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let model = Model::from_index(count(pv(p, 0).round(), 1));
        if model != self.model {
            self.model = model;
            (self.map, self.skipped) = LensMap::parse(&self.text, model);
        }
        let l = self.map.at(ctl(i, 0, pv(p, 1)), ctl(i, 1, pv(p, 2)));
        for (k, v) in [l.k1, l.k2, l.k3, l.p1, l.p2].into_iter().enumerate() {
            set(o, k, Value::Control(v));
        }
    }

    fn problem(&self) -> Option<String> {
        (self.skipped > 0).then(|| format!("{} table lines could not be read (each needs focal mm, focus m and at least k1)", self.skipped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_moves_the_coefficients_between_measurements() {
        let mut m = lens_map(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        m.set_texts(&["18 2 -0.25 0.04\n55 2 -0.05 0.01\n".into()]);
        let d = crate::def("track.lens_map").unwrap();
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None; 5];
        let k1 = |m: &mut Box<dyn Processor>, o: &mut Vec<Value>, focal: f64| {
            m.process(&Cx::at(0.0, 0.001, 0), &p, &[&Value::Control(focal), &Value::Control(2.0)], o);
            o[0].control().unwrap()
        };
        let (wide, mid, tele) = (k1(&mut m, &mut o, 18.0), k1(&mut m, &mut o, 36.5), k1(&mut m, &mut o, 55.0));
        assert!((wide + 0.25).abs() < 1.0e-9 && (tele + 0.05).abs() < 1.0e-9);
        assert!(wide < mid && mid < tele);
        assert!(m.problem().is_none());
        m.set_texts(&["not a row".into()]);
        assert!(m.problem().is_some());
    }
}
