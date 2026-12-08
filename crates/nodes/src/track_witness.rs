//! A second camera's tracks joined to the main camera's for the Camera Solve: a witness camera
//! filming the same instants from elsewhere, a camera bolted to the main one, or the other eye
//! of a stereo pair. The two trackers number their tracks independently, so the same scene
//! point carries two ids; frames of both cameras taken at the same instant are matched by their
//! features (`weavecraft_sfm`), and a witness track sitting on a matched feature votes for the
//! main track on its partner. Witness tracks that win no vote keep ids of their own above
//! [`WITNESS_BASE`], so they still solve within the witness camera.

use std::collections::{BTreeMap, BTreeSet};

use weavecraft_sfm::features::{FeatureOptions, detect_and_describe};
use weavecraft_sfm::image::GrayImage;
use weavecraft_sfm::matching::match_descriptors;
use weavecraft_vision::image::Gray;

/// Ids of witness tracks that match no main track start here.
pub const WITNESS_BASE: u32 = 800_000_000;
/// How close (pixels) a track must sit to a matched feature to take its vote.
const NEAR: f64 = 4.0;

/// A pair of frames taken at the same instant, with each camera's tracks there (id, x, y).
pub struct Pair {
    pub main: Gray,
    pub witness: Gray,
    pub main_tracks: Vec<(u32, f64, f64)>,
    pub witness_tracks: Vec<(u32, f64, f64)>,
}

fn sfm_image(g: &Gray) -> Option<GrayImage> {
    GrayImage::new(g.width, g.height, g.data.clone()).ok()
}

fn nearest(tracks: &[(u32, f64, f64)], x: f64, y: f64) -> Option<u32> {
    tracks
        .iter()
        .map(|(id, tx, ty)| (*id, (tx - x).powi(2) + (ty - y).powi(2)))
        .filter(|(_, d)| *d <= NEAR * NEAR)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
}

/// Each witness track id's main track id, by votes over the pairs; a main track takes at most
/// one witness track (the one with most votes).
pub fn link(pairs: &[Pair]) -> BTreeMap<u32, u32> {
    let opts = FeatureOptions { max_features: 3000, ..FeatureOptions::default() };
    let mut votes: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    for p in pairs.iter().take(8) {
        let (Some(a), Some(b)) = (sfm_image(&p.main), sfm_image(&p.witness)) else { continue };
        let (Ok(fa), Ok(fb)) = (detect_and_describe(&a, &opts), detect_and_describe(&b, &opts)) else { continue };
        for m in match_descriptors(&fa.descriptors, &fb.descriptors, 0.8, 64) {
            let (Some(ka), Some(kb)) = (fa.keypoints.get(m.query), fb.keypoints.get(m.train)) else { continue };
            let (Some(main), Some(wit)) =
                (nearest(&p.main_tracks, f64::from(ka.x), f64::from(ka.y)), nearest(&p.witness_tracks, f64::from(kb.x), f64::from(kb.y)))
            else {
                continue;
            };
            *votes.entry((wit, main)).or_default() += 1;
        }
    }
    // strongest pairings first, each id used once
    let mut ranked: Vec<((u32, u32), u32)> = votes.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = BTreeMap::new();
    let mut taken = BTreeSet::new();
    for ((wit, main), _) in ranked {
        if !out.contains_key(&wit) && taken.insert(main) {
            out.insert(wit, main);
        }
    }
    out
}

/// The id a witness track solves under.
pub fn witness_id(links: &BTreeMap<u32, u32>, id: u32) -> u32 {
    links.get(&id).copied().unwrap_or_else(|| WITNESS_BASE.saturating_add(id % 100_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A textured picture: smooth blobs, so corners are distinct.
    fn texture(w: usize, h: usize, shift: f64) -> Gray {
        let mut data = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f64 + shift, y as f64);
                let v = ((fx * 0.11).sin() * (fy * 0.07).cos() + (fx * 0.031 + fy * 0.053).sin() * 0.7 + ((fx * fy) * 0.0009).sin() * 0.5) * 0.25 + 0.5;
                data[y * w + x] = v as f32;
            }
        }
        Gray::from_vec(w, h, &data)
    }

    #[test]
    fn a_shifted_second_view_links_its_tracks_to_the_main_ones() {
        let (w, h) = (320, 240);
        // the witness sees the scene 12 pixels to the left
        let (main, witness) = (texture(w, h, 0.0), texture(w, h, 12.0));
        let opts = FeatureOptions { max_features: 3000, ..FeatureOptions::default() };
        let corners = detect_and_describe(&sfm_image(&main).unwrap(), &opts).unwrap();
        let main_tracks: Vec<(u32, f64, f64)> =
            corners.keypoints.iter().filter(|k| k.x > 20.0).take(60).enumerate().map(|(i, k)| (i as u32, f64::from(k.x), f64::from(k.y))).collect();
        // the witness tracker numbers the same points differently
        let witness_tracks: Vec<(u32, f64, f64)> = main_tracks.iter().map(|(id, x, y)| (1000 + id * 3, x - 12.0, *y)).collect();
        let links = link(&[Pair { main, witness, main_tracks: main_tracks.clone(), witness_tracks }]);
        let right = links.iter().filter(|(w, m)| (**w - 1000) / 3 == **m).count();
        assert!(right >= 10 && right * 10 >= links.len() * 9, "{right} of {}", links.len());
        assert!(witness_id(&links, 999_999) >= WITNESS_BASE);
    }
}
