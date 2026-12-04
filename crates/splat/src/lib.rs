//! Splat scenes (layer after `nodes`): objects of Gaussians with per-splat hidden, locked and
//! selected flags, edits as commands with an undo history ([`edit`]), the viewer's settings,
//! drawing, picking and overlays ([`view`]), and file helpers over `weavecraft-splat-format`.
//!
//! The GUI's Splat View, the MCP tools and the CLI all drive a [`Session`] with the same
//! [`Command`]s, so what an agent does can be undone in the viewer. The picture comes from the CPU
//! reference renderer in `weavecraft-nodes`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod demo;
pub mod edit;
pub mod math;
pub mod scene;
pub mod view;

use std::path::Path;

pub use edit::{Applied, Command, MAX_UNDO, Mode, Session, Shape, selection_cloud};
pub use scene::{Annotation, CameraPose, GeoAnchor, HIDDEN, LOCKED, Object, SELECTED, Scene};
pub use view::{
    GridPlane, Hit, Segment, ToneMap, ViewSettings, bounds_segments, build_splats, camera_segments, camera_size, frame, grid_segments, pick, render,
};
pub use weavecraft_nodes::OrbitView;
pub use weavecraft_splat_format::{Cloud, Format};

/// What can go wrong with a splat scene.
#[derive(Debug, thiserror::Error)]
pub enum SplatError {
    #[error("there is no object {0}")]
    NoObject(usize),
    #[error("{0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Format(#[from] weavecraft_splat_format::FormatError),
    #[error("{0}")]
    Io(String),
}

/// Opens a PLY, compressed PLY or SPZ file as a scene of one object named after the file.
pub fn open(path: &Path) -> Result<Scene, SplatError> {
    let cloud = weavecraft_splat_format::read_file(path)?;
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Scene");
    Ok(Scene::from_cloud(name, cloud))
}

/// Writes the scene's drawn splats (visible objects, hidden splats left out) in the format the
/// file name asks for (`.ply`, `.compressed.ply`, `.spz`).
pub fn export(scene: &Scene, path: &Path) -> Result<Format, SplatError> {
    Ok(weavecraft_splat_format::write_file(&scene.to_cloud(), path)?)
}

/// Writes only the selected splats.
pub fn export_selection(scene: &Scene, path: &Path) -> Result<Format, SplatError> {
    let cloud = selection_cloud(scene);
    if cloud.is_empty() {
        return Err(SplatError::Invalid("nothing is selected"));
    }
    Ok(weavecraft_splat_format::write_file(&cloud, path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("weavecraft-splat-test-{}-{name}", std::process::id()))
    }

    #[test]
    fn a_scene_round_trips_through_every_file_format() {
        let mut s = Session::new(Scene::from_cloud("t", scene::testing::grid(5)));
        s.apply(&Command::Select { object: 0, shape: Shape::Box { min: [0.0; 3], max: [1.0, 4.0, 4.0] }, mode: Mode::Replace }).unwrap();
        s.apply(&Command::Hide { object: 0, hidden: true }).unwrap();
        for file in ["a.ply", "a.compressed.ply", "a.spz"] {
            let path = temp(file);
            let format = export(&s.scene, &path).unwrap();
            assert_eq!(Some(format), Format::from_path(&path));
            let back = open(&path).unwrap();
            assert_eq!(back.splat_count(), 75, "{file}: the hidden splats stay out");
            std::fs::remove_file(&path).unwrap();
        }
        assert!(open(&temp("missing.ply")).is_err());
        assert!(export_selection(&s.scene, &temp("none.ply")).is_err());
    }
}
