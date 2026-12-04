//! Size bounds every input is held to.

/// Most splats one input frame may carry.
pub const MAX_SPLATS_PER_FRAME: usize = 1 << 22;
/// Most frames a frame sequence may carry.
pub const MAX_FRAMES: usize = 100_000;
/// Most keys a whole clip may hold (about 64 bytes each).
pub const MAX_TOTAL_KEYS: usize = 1 << 25;
/// Most track spans a clip may hold.
pub const MAX_TRACKS: usize = 1 << 24;
/// Highest frame rate accepted.
pub const MAX_FPS: f64 = 1000.0;
/// Longest clip accepted, in seconds.
pub const MAX_DURATION_SECONDS: f64 = 86_400.0;
/// Largest absolute coordinate accepted for a splat centre.
pub const MAX_COORDINATE: f32 = 1.0e9;
/// Most audio tracks one clip may carry.
pub const MAX_AUDIO_TRACKS: usize = 256;
/// Most samples one mono audio track may carry (about 46 minutes at 48 kHz).
pub const MAX_AUDIO_SAMPLES: usize = 1 << 27;
/// Highest audio sample rate accepted.
pub const MAX_SAMPLE_RATE: u32 = 384_000;
/// Most position keys one audio track may carry.
pub const MAX_AUDIO_KEYS: usize = 100_000;
/// Most output frames one call to `mix` may fill.
pub const MAX_MIX_FRAMES: usize = 1 << 20;
/// Largest gain accepted for an audio track.
pub const MAX_GAIN: f32 = 16.0;
/// Most operations one edit list may hold.
pub const MAX_EDIT_OPS: usize = 10_000;
/// Most markers one edit list may hold.
pub const MAX_MARKERS: usize = 100_000;
/// Most sections `simplify` will process.
pub const MAX_SECTIONS: usize = 100_000;
/// Widest or tallest image `compare` will ask a renderer for.
pub const MAX_IMAGE_SIDE: usize = 8192;
/// Most pixels one compared image may have.
pub const MAX_PIXELS: usize = 1 << 24;
/// Most time points `similarity_over_time` will evaluate.
pub const MAX_SAMPLE_TIMES: usize = 100_000;
/// Most entries a timeline may hold.
pub const MAX_TIMELINE_ENTRIES: usize = 4096;
/// Most gaussians a `.4dgs` file may decode to.
pub const MAX_FILE_GAUSSIANS: usize = 1 << 24;
/// Most candidates one nearest-neighbour query examines (keeps degenerate, fully coincident
/// inputs linear instead of quadratic).
pub const MAX_NEIGHBOUR_CANDIDATES: usize = 256;
