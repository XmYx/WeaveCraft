//! The camera sensor database: the active picture area of common sensor formats and recording
//! modes, and `track.sensor`, which turns a lens's focal length in millimetres into the
//! width-relative focal length the lens node and the solver use.
//!
//! Sizes are the nominal active areas in millimetres from public format standards; a recording
//! mode that crops the sensor (16:9 from a 3:2 sensor, a high-frame-rate window) is its own entry.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, pv, set};

/// One sensor format or recording mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sensor {
    pub name: &'static str,
    /// Active width and height in millimetres.
    pub width_mm: f64,
    pub height_mm: f64,
}

/// Every known sensor, in the order the node's choice parameter lists them.
pub const SENSORS: [Sensor; 14] = [
    Sensor { name: "Full frame 3:2", width_mm: 36.0, height_mm: 24.0 },
    Sensor { name: "Full frame 16:9", width_mm: 36.0, height_mm: 20.25 },
    Sensor { name: "APS-C 3:2", width_mm: 23.6, height_mm: 15.7 },
    Sensor { name: "APS-C (Canon) 3:2", width_mm: 22.3, height_mm: 14.9 },
    Sensor { name: "Super 35 4-perf", width_mm: 24.89, height_mm: 18.66 },
    Sensor { name: "Super 35 16:9", width_mm: 24.89, height_mm: 14.0 },
    Sensor { name: "Super 16", width_mm: 12.52, height_mm: 7.41 },
    Sensor { name: "Micro Four Thirds 4:3", width_mm: 17.3, height_mm: 13.0 },
    Sensor { name: "Micro Four Thirds 16:9", width_mm: 17.3, height_mm: 9.73 },
    Sensor { name: "1-inch 3:2", width_mm: 13.2, height_mm: 8.8 },
    Sensor { name: "2/3-inch 16:9", width_mm: 9.6, height_mm: 5.4 },
    Sensor { name: "1/2.3-inch 4:3", width_mm: 6.17, height_mm: 4.55 },
    Sensor { name: "Medium format 4:3", width_mm: 43.8, height_mm: 32.9 },
    Sensor { name: "Large format 65 mm", width_mm: 54.12, height_mm: 25.58 },
];

/// The choice names, matching [`SENSORS`] one for one.
const NAMES: [&str; 14] = [
    "Full frame 3:2",
    "Full frame 16:9",
    "APS-C 3:2",
    "APS-C (Canon) 3:2",
    "Super 35 4-perf",
    "Super 35 16:9",
    "Super 16",
    "Micro Four Thirds 4:3",
    "Micro Four Thirds 16:9",
    "1-inch 3:2",
    "2/3-inch 16:9",
    "1/2.3-inch 4:3",
    "Medium format 4:3",
    "Large format 65 mm",
];

/// The sensor named `name` (case-insensitive), if the database has it.
pub fn find(name: &str) -> Option<&'static Sensor> {
    SENSORS.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim()))
}

/// The sensor at choice index `i`, held to the table.
pub fn at(i: usize) -> &'static Sensor {
    SENSORS.get(i).unwrap_or(&SENSORS[0])
}

impl Sensor {
    /// A lens of `focal_mm` as a fraction of the sensor width (what `track.lens` takes).
    pub fn focal_fraction(&self, focal_mm: f64) -> f64 {
        if focal_mm.is_finite() && focal_mm > 0.0 { focal_mm / self.width_mm } else { 1.0 }
    }

    /// Horizontal field of view in degrees.
    pub fn horizontal_fov(&self, focal_mm: f64) -> f64 {
        2.0 * (self.width_mm / (2.0 * focal_mm.max(1e-3))).atan().to_degrees()
    }
}

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.sensor",
            "Camera Sensor",
            place(),
            "Looks up a camera's sensor size and turns a focal length in millimetres into the lens node's focal input.",
            sensor,
        )
        .o("focal", K::Control)
        .o("fov", K::Control)
        .c("sensor", "Sensor", 0, &NAMES)
        .p("mm", "Focal length (mm)", 35.0, 1.0, 1200.0),
    );
}

struct SensorNode;

fn sensor(_: &Setup) -> Box<dyn Processor> {
    Box::new(SensorNode)
}

impl Processor for SensorNode {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let s = at(pv(p, 0).max(0.0) as usize);
        set(o, 0, Value::Control(s.focal_fraction(pv(p, 1))));
        set(o, 1, Value::Control(s.horizontal_fov(pv(p, 1))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_the_table_and_are_unique() {
        for (n, s) in NAMES.iter().zip(&SENSORS) {
            assert_eq!(*n, s.name);
        }
        let mut seen = std::collections::BTreeSet::new();
        assert!(SENSORS.iter().all(|s| seen.insert(s.name) && s.width_mm > s.height_mm * 0.5 && s.height_mm > 0.0));
    }

    #[test]
    fn a_50mm_lens_on_full_frame_sees_about_39_degrees() {
        let s = find("full frame 3:2").unwrap_or(&SENSORS[0]);
        assert!((s.horizontal_fov(50.0) - 39.6).abs() < 0.1);
        assert!((s.focal_fraction(36.0) - 1.0).abs() < 1e-9);
        assert_eq!(find("no such sensor"), None);
    }

    #[test]
    fn the_node_outputs_the_width_relative_focal_length() {
        let mut n = sensor(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None, Value::None];
        n.process(&Cx::at(0.0, 0.016, 0), &[2.0, 23.6], &[], &mut o);
        assert!((o[0].control().unwrap_or(0.0) - 1.0).abs() < 1e-9);
    }
}
