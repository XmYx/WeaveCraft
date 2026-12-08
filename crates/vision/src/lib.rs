//! WeaveCraft's vision layer (between format and nodes): the maths behind the Track workspace.
//!
//! Everything here works on plain buffers and knows nothing about the graph, threads or the UI,
//! so each algorithm is tested alone and the nodes, the CLI and the app share one implementation.
//!
//! - [`image`]: greyscale images, bilinear sampling, gradients and pyramids.
//! - [`klt`]: pyramidal Lucas–Kanade point tracking with a forward–backward check, prediction
//!   and re-acquisition through occlusion, and a seam for learned motion models.
//! - [`planar`]: inverse-compositional homography tracking of planar regions, in depth-ordered
//!   layers, and [`mesh`]: mesh-warp tracking of deforming surfaces.
//! - [`geom`]: homographies, essential matrices, triangulation and resection.
//! - [`camera`]: intrinsics with the shared lens model ([`weavecraft_core::lens`]), anamorphic
//!   squeeze and rolling shutter.
//! - [`ba`]: bundle adjustment (Levenberg–Marquardt with a Schur complement), with survey points
//!   and distances as constraints.
//! - [`solve`]: the camera, moving-object and multi-camera (witness) solve from 2D tracks, and
//!   solve refinement.
//! - [`colmap`]: the documented COLMAP text format, for training splats from a solve.
//! - [`export`], [`usd`], [`fbx`] and [`abc`]: the solved camera and points for 3D and
//!   compositing apps (Blender, Nuke, Maya, After Effects scripts; USD, FBX and Alembic files).
//! - [`depth`], [`stabilise`], [`roto`], [`face`] and [`kinematic`]: dense depth, stabilising and
//!   clean plates, prompted segmentation into roto shapes, head tracking and articulated solves.
//! - [`hands`]: hands followed over frames, steadied, with the measures a gesture reader needs.
//!
//! Algorithms come from the published literature (Lucas–Kanade 1981, Bouguet's pyramidal
//! implementation notes, Baker–Matthews 2004, Hartley–Zisserman, Triggs et al. 2000, Umeyama
//! 1991); no product's code was read.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod abc;
pub mod ba;
pub mod camera;
pub mod colmap;
pub mod depth;
pub mod export;
pub mod face;
pub mod fbx;
pub mod geom;
pub mod hands;
pub mod image;
pub mod kinematic;
pub mod klt;
pub mod mesh;
pub mod planar;
pub mod roto;
pub mod solve;
pub mod sphere;
pub mod stabilise;
pub mod usd;

pub use camera::{Intrinsics, Pose};
pub use image::{Gray, Pyramid, Rgba};

/// Bounds every input-derived size is held to.
pub mod limits {
    /// The most tracks one solve takes.
    pub const MAX_TRACKS: usize = 20_000;
    /// The most frames (views) one solve takes.
    pub const MAX_VIEWS: usize = 20_000;
    /// The most observations one solve takes.
    pub const MAX_OBSERVATIONS: usize = 2_000_000;
    /// The most keyframes bundle adjustment optimises together.
    pub const MAX_KEYFRAMES: usize = 120;
    /// The longest image side the trackers accept.
    pub const MAX_SIDE: usize = 16_384;
    /// The most vertices a mesh-warp tracker has on one side.
    pub const MAX_MESH_SIDE: usize = 24;
    /// The most depth planes a sweep tests.
    pub const MAX_DEPTH_PLANES: usize = 512;
}
