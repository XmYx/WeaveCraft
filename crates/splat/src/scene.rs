//! A splat scene: objects (each a cloud of Gaussians with per-splat hidden, locked and selected
//! flags), annotations, camera poses and the real-world anchors set by alignment.
//!
//! Objects sit behind `Arc`, so a snapshot for undo shares everything an edit did not touch.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use weavecraft_splat_format::Cloud;

/// The splat is hidden: not drawn, not selectable, not exported.
pub const HIDDEN: u8 = 1;
/// The splat is locked: drawn, but selection and edits skip it.
pub const LOCKED: u8 = 2;
/// The splat is selected.
pub const SELECTED: u8 = 4;

/// The most objects, annotations and cameras a scene holds.
pub const MAX_OBJECTS: usize = 256;
pub const MAX_NOTES: usize = 1000;
pub const MAX_CAMERAS: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub name: String,
    pub cloud: Cloud,
    pub flags: Vec<u8>,
    /// Drawn and exported at all.
    pub visible: bool,
}

impl Object {
    pub fn new(name: impl Into<String>, cloud: Cloud) -> Object {
        let flags = vec![0; cloud.len()];
        Object { name: clean_name(&name.into()), cloud, flags, visible: true }
    }

    pub fn len(&self) -> usize {
        self.cloud.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cloud.is_empty()
    }

    pub fn flag(&self, i: usize, f: u8) -> bool {
        self.flags.get(i).is_some_and(|v| v & f != 0)
    }

    /// Neither hidden nor locked: selectable and editable.
    pub fn live(&self, i: usize) -> bool {
        self.flags.get(i).is_some_and(|v| v & (HIDDEN | LOCKED) == 0)
    }

    pub fn set(&mut self, i: usize, f: u8, on: bool) {
        if let Some(v) = self.flags.get_mut(i) {
            if on {
                *v |= f;
            } else {
                *v &= !f;
            }
        }
    }

    pub fn count(&self, f: u8) -> usize {
        self.flags.iter().filter(|v| **v & f != 0).count()
    }

    /// The selected splats that may be edited.
    pub fn selected(&self) -> Vec<usize> {
        (0..self.len()).filter(|i| self.flag(*i, SELECTED) && self.live(*i)).collect()
    }

    /// The splats drawn: not hidden.
    pub fn shown(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.len()).filter(|i| !self.flag(*i, HIDDEN))
    }

    /// Cuts the flags to the cloud's length (after anything that may have changed it).
    pub fn fit(&mut self) {
        self.flags.resize(self.cloud.len(), 0);
    }
}

/// A short label: control characters dropped, at most 80 characters.
pub fn clean_name(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(80).collect();
    let t = t.trim().to_string();
    if t.is_empty() { "Object".to_string() } else { t }
}

/// A note pinned to a point in the scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub pos: [f32; 3],
    pub text: String,
}

/// A camera: where it stands, how it is turned (w, x, y, z) and its vertical field of view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraPose {
    pub name: String,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub fov_deg: f32,
}

/// Where the scene's origin is on Earth, in degrees and metres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeoAnchor {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub objects: Vec<Arc<Object>>,
    pub annotations: Vec<Annotation>,
    pub cameras: Vec<CameraPose>,
    pub geo: Option<GeoAnchor>,
    /// Set once the scene has been scaled to a known size: the units are metres.
    pub in_metres: bool,
}

impl Scene {
    pub fn from_cloud(name: &str, cloud: Cloud) -> Scene {
        Scene { objects: vec![Arc::new(Object::new(name, cloud))], ..Scene::default() }
    }

    pub fn splat_count(&self) -> usize {
        self.objects.iter().map(|o| o.len()).sum()
    }

    pub fn object(&self, i: usize) -> Result<&Object, crate::SplatError> {
        self.objects.get(i).map(|o| &**o).ok_or(crate::SplatError::NoObject(i))
    }

    /// A mutable object (copied first when an undo snapshot shares it).
    pub fn object_mut(&mut self, i: usize) -> Result<&mut Object, crate::SplatError> {
        self.objects.get_mut(i).map(Arc::make_mut).ok_or(crate::SplatError::NoObject(i))
    }

    pub fn add_object(&mut self, o: Object) -> Result<usize, crate::SplatError> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(crate::SplatError::Invalid("too many objects"));
        }
        self.objects.push(Arc::new(o));
        Ok(self.objects.len() - 1)
    }

    /// The box around the splats that are drawn.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut out: Option<([f32; 3], [f32; 3])> = None;
        for o in self.objects.iter().filter(|o| o.visible) {
            for i in o.shown() {
                let Some(p) = o.cloud.pos.get(i) else { continue };
                out = Some(match out {
                    None => (*p, *p),
                    Some((lo, hi)) => (std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k]))),
                });
            }
        }
        out
    }

    /// The splats to export: visible objects, hidden splats left out, as one cloud.
    pub fn to_cloud(&self) -> Cloud {
        let degree = self.objects.iter().filter(|o| o.visible).map(|o| o.cloud.sh_degree).max().unwrap_or(0);
        let mut out = Cloud::new(degree);
        for o in self.objects.iter().filter(|o| o.visible) {
            for i in o.shown() {
                out.push_from(&o.cloud, i);
            }
        }
        out
    }

    pub fn selected_count(&self) -> usize {
        self.objects.iter().map(|o| o.selected().len()).sum()
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A grid of `n`³ splats one unit apart, with a small spread of colours.
    pub fn grid(n: usize) -> Cloud {
        let mut c = Cloud::new(1);
        for x in 0..n {
            for y in 0..n {
                for z in 0..n {
                    let sh: Vec<f32> = (0..9).map(|k| ((x + y + z + k) as f32 * 0.7).sin() * 0.2).collect();
                    c.push(
                        [x as f32, y as f32, z as f32],
                        [0.1; 3],
                        [1.0, 0.0, 0.0, 0.0],
                        0.5 + 0.05 * ((x + y + z) % 10) as f32,
                        [0.1 * x as f32, 0.2, 0.3],
                        &sh,
                    );
                }
            }
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_decide_what_is_drawn_selectable_and_exported() {
        let mut s = Scene::from_cloud("a", testing::grid(3));
        let o = s.object_mut(0).unwrap();
        o.set(0, HIDDEN, true);
        o.set(1, LOCKED, true);
        o.set(1, SELECTED, true);
        o.set(2, SELECTED, true);
        assert_eq!(s.object(0).unwrap().selected(), vec![2]);
        assert_eq!(s.to_cloud().len(), 26);
        assert_eq!(s.splat_count(), 27);
        assert!(s.object(5).is_err());
    }

    #[test]
    fn snapshots_share_untouched_objects() {
        let mut s = Scene::from_cloud("a", testing::grid(2));
        s.add_object(Object::new("b", testing::grid(2))).unwrap();
        let snap = s.clone();
        s.object_mut(1).unwrap().set(0, HIDDEN, true);
        assert!(Arc::ptr_eq(&s.objects[0], &snap.objects[0]));
        assert!(!Arc::ptr_eq(&s.objects[1], &snap.objects[1]));
        assert!(!snap.objects[1].flag(0, HIDDEN));
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  \u{7}Chair\n "), "Chair");
        assert_eq!(clean_name("\n"), "Object");
        assert_eq!(clean_name(&"x".repeat(500)).len(), 80);
    }
}
