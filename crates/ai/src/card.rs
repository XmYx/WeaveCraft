//! Model cards: the allowlisted models WeaveCraft can fetch and run, one card each.
//!
//! A card is compiled in, so the list is auditable in review and never fetched at run time. It
//! names the model's family, its weight licence (an SPDX expression or a named licence), its terms
//! beyond the licence, the published paper it implements, and every file it needs, pinned by URL
//! (with the publisher's revision) and SHA-256.
//!
//! **Restricted weights** (decision approved by the maintainer on 2026-12-04, docs/SPEC.md §8): a
//! model whose weight licence is not on the house allowlist, or whose terms restrict use
//! (non-commercial, research-only, OpenRAIL use restrictions, community or custom terms), is
//! listed with a clear label, its licence link and its key restrictions, and downloads only after
//! the user accepts that licence for that model ([`crate::licence::LicenceBook`]). Nothing accepts
//! a licence on the user's behalf. Our own code and dependencies stay on the allowlist. Gated
//! weights (the host requires an account) are refused, since we cannot fetch them.
//!
//! The list with its licences is also in `docs/models.md`; a test keeps the two in step.

use crate::error::AiError;

/// The house licence allowlist (AGENTS.md), as SPDX identifiers.
pub const LICENCE_ALLOWLIST: &[&str] = &[
    "ISC",
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "Apache-2.0",
    "Unicode-3.0",
    "OFL-1.1",
    "Ubuntu-font-1.0",
    "Bitstream-Vera",
    "CC0-1.0",
    "CC-BY-4.0",
    "CC-BY-SA-4.0",
    "Zlib",
    "BSL-1.0",
    "0BSD",
    "Unlicense",
    "IJG",
    "NCSA",
    "CDLA-Permissive-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "LicenseRef-Public-Domain",
];

/// Whether an SPDX expression is allowed: every identifier in it is on the allowlist. `OR`,
/// `AND` and parentheses are understood; `X WITH Y` counts as one identifier.
pub fn licence_allowed(expr: &str) -> bool {
    let cleaned = expr.replace(['(', ')'], " ");
    let mut any = false;
    for part in cleaned.split(" OR ").flat_map(|p| p.split(" AND ")) {
        let id = part.split_whitespace().collect::<Vec<_>>().join(" ");
        if id.is_empty() {
            continue;
        }
        if !LICENCE_ALLOWLIST.contains(&id.as_str()) {
            return false;
        }
        any = true;
    }
    any
}

/// What the model's terms add to its licence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Terms {
    /// Nothing beyond the licence.
    Open,
    /// Research use only.
    ResearchOnly,
    /// No commercial use.
    NonCommercial,
    /// Use-based restrictions (OpenRAIL-style), a community licence or other custom terms.
    Custom,
    /// The host asks for an account or an agreement before downloading.
    Gated,
}

impl Terms {
    /// The short label the app shows next to a restricted model.
    pub fn label(self) -> &'static str {
        match self {
            Terms::Open => "open",
            Terms::ResearchOnly => "research only",
            Terms::NonCommercial => "non-commercial",
            Terms::Custom => "custom terms",
            Terms::Gated => "gated",
        }
    }
}

/// What a model makes or reads, for the catalogue's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    ImageGeneration,
    ImageEditing,
    Upscaling,
    Depth,
    Segmentation,
    Video,
    AudioAndMusic,
    Speech,
    Text,
    ThreeD,
}

impl Family {
    pub const ALL: [Family; 10] = [
        Family::ImageGeneration,
        Family::ImageEditing,
        Family::Upscaling,
        Family::Depth,
        Family::Segmentation,
        Family::Video,
        Family::AudioAndMusic,
        Family::Speech,
        Family::Text,
        Family::ThreeD,
    ];

    /// The English section name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Family::ImageGeneration => "Image generation",
            Family::ImageEditing => "Image editing",
            Family::Upscaling => "Upscaling",
            Family::Depth => "Depth",
            Family::Segmentation => "Segmentation",
            Family::Video => "Video",
            Family::AudioAndMusic => "Audio and music",
            Family::Speech => "Speech",
            Family::Text => "Text",
            Family::ThreeD => "3D",
        }
    }
}

/// One file a model needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelFile {
    /// The file's name in the model's folder.
    pub name: &'static str,
    /// Where it downloads from, pinned to the publisher's revision.
    pub url: &'static str,
    /// Its SHA-256, checked after every download and before every load.
    pub sha256: &'static str,
    /// Its size in bytes, shown before the user agrees.
    pub bytes: u64,
}

/// One model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelCard {
    /// Stable id, a token (letters, digits, `-`, `_`), stored in documents and settings.
    pub id: &'static str,
    /// The name the app shows: "AI …", never a vendor or model name (AGENTS.md §3).
    pub label: &'static str,
    /// What it does, as a craft-ai-core capability (`video.depth`, `audio.embed`).
    pub capability: &'static str,
    pub family: Family,
    /// The weights' licence: an SPDX expression, or the licence's own name when it has no SPDX id.
    pub licence: &'static str,
    /// The licence text, pinned where the publisher allows (shown before a restricted download).
    pub licence_url: &'static str,
    pub terms: Terms,
    /// The licence's key restrictions in a few words ("non-commercial use only"); empty when open.
    pub restrictions: &'static str,
    /// The model's page at the pinned revision.
    pub source: &'static str,
    /// The published paper the engine implements.
    pub paper: &'static str,
    /// The credit the licence asks for, shown in About and docs/models.md.
    pub credit: &'static str,
    pub files: &'static [ModelFile],
    /// The engine that runs it (`burn`).
    pub engine: &'static str,
    /// The node types that use it, in the order their model choice lists it.
    pub nodes: &'static [&'static str],
    /// Rough working memory in MiB, for the user deciding what to keep loaded.
    pub memory_mb: u64,
}

impl ModelCard {
    /// Download size in bytes.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }

    /// Download size in whole megabytes, rounded up.
    pub fn megabytes(&self) -> u64 {
        self.bytes().div_ceil(1_000_000)
    }

    /// Whether the weights' licence is outside the allowlist or restricts use, so the user must
    /// accept it before the first download.
    pub fn restricted(&self) -> bool {
        self.terms != Terms::Open || !licence_allowed(self.licence)
    }

    /// The label shown with a restricted model: "non-commercial · CC-BY-NC-4.0".
    pub fn licence_label(&self) -> String {
        if self.restricted() { format!("{} · {}", self.terms.label(), self.licence) } else { self.licence.to_string() }
    }

    /// `Ok` when WeaveCraft may list the model: every file pinned to an https URL with a full
    /// SHA-256, and a restricted model's licence link and key restrictions stated. Gated weights
    /// are refused.
    pub fn check(&self) -> Result<(), AiError> {
        let refuse = |why: String| Err(AiError::Refused { label: self.label.into(), why });
        if self.licence.trim().is_empty() {
            return refuse("it names no licence".into());
        }
        if self.terms == Terms::Gated {
            return refuse("its host requires an account to download it".into());
        }
        if self.restricted() && (!self.licence_url.starts_with("https://") || self.restrictions.trim().is_empty()) {
            return refuse("its restricted licence has no link or no stated restrictions".into());
        }
        if self.files.is_empty() {
            return refuse("it lists no files".into());
        }
        for f in self.files {
            let hex = f.sha256.len() == 64 && f.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if !f.url.starts_with("https://") || !hex || f.name.is_empty() || f.name.contains(['/', '\\']) || f.name.starts_with('.') {
                return refuse(format!("its file {} is not pinned by https URL and SHA-256", f.name));
            }
        }
        Ok(())
    }
}

/// Depth Anything V2, small: relative depth from one picture (Apache-2.0; the base and large
/// weights are non-commercial and are not offered).
pub const DEPTH_SMALL: ModelCard = ModelCard {
    id: "depth-small",
    label: "AI Depth",
    capability: "video.depth",
    family: Family::Depth,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf/tree/5426e4f0f36572d16453bbda7a8389317b1bef99",
    paper: "L. Yang et al., Depth Anything V2, NeurIPS 2024 (arXiv:2406.09414); R. Ranftl et al., Vision Transformers for Dense Prediction, ICCV 2021; M. Oquab et al., DINOv2, TMLR 2024",
    credit: "Depth Anything V2 Small, by the Depth Anything authors (HKU and TikTok), Apache-2.0",
    files: &[ModelFile {
        name: "model.safetensors",
        url: "https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf/resolve/5426e4f0f36572d16453bbda7a8389317b1bef99/model.safetensors",
        sha256: "3152477ce0d8d6978d76b995120de97cb5b928701fd0f817769f59e249a16b70",
        bytes: 99_173_660,
    }],
    engine: "burn",
    nodes: &["ai.depth"],
    memory_mb: 400,
};

/// Promptable segmentation, pruned small encoder (SlimSAM-50): fast enough to follow clicks live.
pub const SELECT_FAST: ModelCard = ModelCard {
    id: "select-fast",
    label: "AI Select (fast)",
    capability: "video.segment",
    family: Family::Segmentation,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/nielsr/slimsam-50-uniform/tree/2a2699253149cf2eaf4097f9ff925ce41df4a2b9",
    paper: "A. Kirillov et al., Segment Anything, ICCV 2023 (arXiv:2304.02643); Z. Chen et al., SlimSAM: 0.1% Data Makes Segment Anything Slim, NeurIPS 2024 (arXiv:2312.05284)",
    credit: "SlimSAM-50 (uniform), by Zigeng Chen et al., in the SamModel layout; Segment Anything by Meta AI; Apache-2.0",
    files: &[ModelFile {
        name: "model.safetensors",
        url: "https://huggingface.co/nielsr/slimsam-50-uniform/resolve/2a2699253149cf2eaf4097f9ff925ce41df4a2b9/model.safetensors",
        sha256: "c6146291d993f315ae1951e1209555d6c9dea1404546dc54edbc3f15fb1d8e69",
        bytes: 111_884_344,
    }],
    engine: "burn",
    nodes: &["ai.segment"],
    memory_mb: 600,
};

/// Promptable segmentation, base encoder (SAM ViT-B): finer edges, slower.
pub const SELECT: ModelCard = ModelCard {
    id: "select",
    label: "AI Select",
    capability: "video.segment",
    family: Family::Segmentation,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/facebook/sam-vit-base/tree/70c1a07f894ebb5b307fd9eaaee97b9dfc16068f",
    paper: "A. Kirillov et al., Segment Anything, ICCV 2023 (arXiv:2304.02643)",
    credit: "Segment Anything (ViT-B), by Meta AI, Apache-2.0",
    files: &[ModelFile {
        name: "model.safetensors",
        url: "https://huggingface.co/facebook/sam-vit-base/resolve/70c1a07f894ebb5b307fd9eaaee97b9dfc16068f/model.safetensors",
        sha256: "892c410e496344e527255ccdcb2cb7244a609acb5389c7c4fdba1288f861c579",
        bytes: 374_979_480,
    }],
    engine: "burn",
    nodes: &["ai.segment"],
    memory_mb: 1200,
};

/// Unconditional image diffusion trained on cat photographs (DDPM, 256 × 256): new pictures from
/// noise, or a picture repainted in the model's subject.
pub const IMAGE_CATS: ModelCard = ModelCard {
    id: "image-cats",
    label: "AI Image (cats)",
    capability: "image.generate",
    family: Family::ImageGeneration,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/google/ddpm-cat-256/tree/82ca0d5db4a5ec6ff0e9be8d86852490bc18a3d9",
    paper: "J. Ho, A. Jain and P. Abbeel, Denoising Diffusion Probabilistic Models, NeurIPS 2020 (arXiv:2006.11239); J. Song, C. Meng and S. Ermon, Denoising Diffusion Implicit Models, ICLR 2021; C. Meng et al., SDEdit, ICLR 2022",
    credit: "DDPM LSUN cat 256, by the DDPM authors (Google), Apache-2.0",
    files: &[ModelFile {
        name: "diffusion_pytorch_model.safetensors",
        url: "https://huggingface.co/google/ddpm-cat-256/resolve/82ca0d5db4a5ec6ff0e9be8d86852490bc18a3d9/diffusion_pytorch_model.safetensors",
        sha256: "0806be43de621861d03d96670492ea2e65943c96155b5d1c81bcc813668946a9",
        bytes: 454_741_132,
    }],
    engine: "burn",
    nodes: &["ai.image"],
    memory_mb: 1500,
};

/// Music source separation into vocals, drums, bass and other (hybrid transformer network, the
/// published four-source checkpoint). The code is MIT; the weights' licence is unclear, because
/// the training data included research-only sets, so the card is research use only.
pub const SONG_STEMS: ModelCard = ModelCard {
    id: "sep-song4",
    label: "AI Stem Separation",
    capability: "audio.separate",
    family: Family::AudioAndMusic,
    licence: "LicenseRef-Unclear-Weights",
    licence_url: "https://github.com/adefossez/demucs/blob/829d21890023800713e5dd231c67e43ecc06069b/README.md#license",
    terms: Terms::ResearchOnly,
    restrictions: "research use only; the weights' licence is unclear (their training data included research-only sets)",
    source: "https://huggingface.co/adefossez/HTDemucs/tree/cbc8a9b1a87023b7fd74e7b3412e6321c0eab003",
    paper: "S. Rouard, F. Massa and A. Défossez, Hybrid Transformers for Music Source Separation, ICASSP 2023 (arXiv:2211.08553); A. Défossez, Hybrid Spectrogram and Waveform Source Separation, MDX Workshop 2021 (arXiv:2111.03600)",
    credit: "Hybrid Transformer source separation, by Simon Rouard, Francisco Massa and Alexandre Défossez (Meta AI); code MIT, weights' licence unclear (research use only)",
    files: &[ModelFile {
        name: "955717e8.safetensors",
        url: "https://huggingface.co/adefossez/HTDemucs/resolve/cbc8a9b1a87023b7fd74e7b3412e6321c0eab003/955717e8.safetensors",
        sha256: "d9fa14133cfcc034a6758923bb3a8ca9f8dfd0b582134643bbf83f72c17576dd",
        bytes: 84_025_440,
    }],
    engine: "burn",
    nodes: &[],
    memory_mb: 2500,
};

/// Hand tracking for Hands mode and the hand nodes: a palm detector and a hand landmark network
/// in one bundle (TFLite, read as it is).
pub const HAND_TRACKING: ModelCard = ModelCard {
    id: "hands",
    label: "AI Hand Tracking",
    capability: "video.hands",
    family: Family::Video,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/litert-community/MediaPipe-HandLandmarker-Full/tree/74806d5014cdd5bd6ce94a80a0e4e93ae4cf2f9b",
    paper: "F. Zhang et al., MediaPipe Hands: On-device Real-time Hand Tracking, CV4ARVR 2020 (arXiv:2006.10214)",
    credit: "MediaPipe Hand Landmarker (full), by Google, Apache-2.0",
    files: &[ModelFile {
        name: "hand_landmarker.task",
        url: "https://huggingface.co/litert-community/MediaPipe-HandLandmarker-Full/resolve/74806d5014cdd5bd6ce94a80a0e4e93ae4cf2f9b/hand_landmarker.task",
        sha256: "fbc2a30080c3c557093b5ddfc334698132eb341044ccee322ccf8bcf3607cde1",
        bytes: 7_819_105,
    }],
    engine: "burn",
    nodes: &["control.hands_in", "control.hand_zone"],
    memory_mb: 120,
};

/// Optical flow between two frames (NeuFlow v2: a light CNN backbone, global matching at 1/16
/// scale, iterative refinement at 1/8 and a learned upsampler). Auto Track uses it to seed KLT.
pub const MOTION: ModelCard = ModelCard {
    id: "motion-flow",
    label: "AI Motion",
    capability: "video.flow",
    family: Family::Video,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/Study-is-happy/neuflow-v2/tree/79ae2f4589456d4d369aaef4955c7db5918c3436",
    paper: "Z. Zhang et al., NeuFlow v2: High-Efficiency Optical Flow Estimation on Edge Devices, 2024 (arXiv:2408.10161)",
    credit: "NeuFlow v2, by Zhiyong Zhang, Aniket Gupta, Huaizu Jiang and Hanumant Singh (Northeastern University), Apache-2.0",
    files: &[ModelFile {
        name: "model.safetensors",
        url: "https://huggingface.co/Study-is-happy/neuflow-v2/resolve/79ae2f4589456d4d369aaef4955c7db5918c3436/model.safetensors",
        sha256: "db63964dc403b3ddac1ed3283ab001e36232ac0c8b73b450be722bb398347e4c",
        bytes: 36_155_296,
    }],
    engine: "burn",
    nodes: &["track.auto"],
    memory_mb: 600,
};

/// Face tracking for the AI Faces node and the Face Tracker's automatic box: a face detector and
/// a face landmark network (478 points) in one bundle (TFLite, read as it is).
pub const FACE_TRACKING: ModelCard = ModelCard {
    id: "faces",
    label: "AI Face Tracking",
    capability: "video.faces",
    family: Family::Video,
    licence: "Apache-2.0",
    licence_url: "https://www.apache.org/licenses/LICENSE-2.0",
    terms: Terms::Open,
    restrictions: "",
    source: "https://huggingface.co/litert-community/MediaPipe-FaceLandmarker/tree/cfb66f449dc5cb9f8dada3d52174d4cdae1c9ef1",
    paper: "V. Bazarevsky et al., BlazeFace: Sub-millisecond Neural Face Detection on Mobile GPUs, 2019 (arXiv:1907.05047); Y. Kartynnik et al., Real-time Facial Surface Geometry from Monocular Video on Mobile GPUs, 2019 (arXiv:1907.06724)",
    credit: "MediaPipe Face Landmarker, by Google, Apache-2.0",
    files: &[ModelFile {
        name: "face_landmarker.task",
        url: "https://huggingface.co/litert-community/MediaPipe-FaceLandmarker/resolve/cfb66f449dc5cb9f8dada3d52174d4cdae1c9ef1/face_landmarker.task",
        sha256: "64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff",
        bytes: 3_758_596,
    }],
    engine: "burn",
    nodes: &["track.ai_faces"],
    memory_mb: 120,
};

/// Node types whose model is optional: the model runs only while the named switch parameter is
/// on (at least 0.5; off when the document does not set it), so a document with the switch off
/// needs no download.
pub const OPTIONAL_MODELS: &[(&str, &str)] = &[("track.auto", "ai")];

/// Whether a node of type `kind` with these parameters uses its model: always for an AI node,
/// and for a node in [`OPTIONAL_MODELS`] only while its switch is on.
pub fn model_wanted(kind: &str, params: &std::collections::BTreeMap<String, f64>) -> bool {
    match OPTIONAL_MODELS.iter().find(|(k, _)| *k == kind) {
        Some((_, switch)) => params.get(*switch).is_some_and(|v| v.is_finite() && *v >= 0.5),
        None => true,
    }
}

/// Every card, offered or not; [`offered`] filters.
pub fn catalog() -> &'static [ModelCard] {
    static CARDS: &[ModelCard] = &[DEPTH_SMALL, SELECT_FAST, SELECT, IMAGE_CATS, SONG_STEMS, HAND_TRACKING, MOTION, FACE_TRACKING];
    CARDS
}

/// The card with this id.
pub fn card(id: &str) -> Option<&'static ModelCard> {
    catalog().iter().find(|c| c.id == id)
}

/// The cards that pass [`ModelCard::check`].
pub fn offered() -> impl Iterator<Item = &'static ModelCard> {
    catalog().iter().filter(|c| c.check().is_ok())
}

/// The offered cards a node type can use, in the order its `model` choice lists them.
pub fn for_node(kind: &str) -> Vec<&'static ModelCard> {
    offered().filter(|c| c.nodes.contains(&kind)).collect()
}

/// The card a node of type `kind` uses when its `model` choice is `choice` (an index, as stored
/// in the document; out-of-range or non-finite picks the first).
pub fn for_node_choice(kind: &str, choice: Option<f64>) -> Option<&'static ModelCard> {
    let cards = for_node(kind);
    let i = match choice {
        Some(v) if v.is_finite() && v >= 0.0 => v.round() as usize,
        _ => 0,
    };
    cards.get(i).or_else(|| cards.first()).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn licence_expressions() {
        assert!(licence_allowed("Apache-2.0"));
        assert!(licence_allowed("MIT OR Apache-2.0"));
        assert!(licence_allowed("(MIT AND BSD-3-Clause)"));
        assert!(licence_allowed("Apache-2.0 WITH LLVM-exception"));
        assert!(!licence_allowed("CC-BY-NC-4.0"));
        assert!(!licence_allowed("MIT OR CC-BY-NC-4.0"), "every identifier must be allowed");
        assert!(!licence_allowed("creativeml-openrail-m"));
        assert!(!licence_allowed(""));
        assert!(!licence_allowed("GPL-3.0-only"));
    }

    #[test]
    fn every_card_is_offerable_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for c in catalog() {
            assert!(c.check().is_ok(), "{} {:?}", c.id, c.check());
            assert!(c.licence_url.starts_with("https://"), "{}", c.id);
            assert!(seen.insert(c.id), "duplicate {}", c.id);
            assert!(c.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{}", c.id);
            assert!(c.label.starts_with("AI "), "{}: AI features are labelled AI …", c.label);
            assert!(c.capability.split_once('.').is_some());
            assert!(c.bytes() > 0);
        }
    }

    #[test]
    fn restricted_cards_are_listed_only_with_their_licence_and_restrictions() {
        let nc = ModelCard { licence: "CC-BY-NC-4.0", terms: Terms::NonCommercial, ..DEPTH_SMALL };
        assert!(nc.restricted());
        assert!(matches!(nc.check(), Err(AiError::Refused { .. })), "no stated restrictions");
        let nc = ModelCard { restrictions: "non-commercial use only", licence_url: "https://creativecommons.org/licenses/by-nc/4.0/", ..nc };
        assert!(nc.check().is_ok());
        assert_eq!(nc.licence_label(), "non-commercial · CC-BY-NC-4.0");
        let rail = ModelCard { licence: "CreativeML OpenRAIL-M", terms: Terms::Custom, restrictions: "use-based restrictions", ..nc };
        assert!(rail.restricted() && rail.check().is_ok());
        assert!(ModelCard { terms: Terms::Gated, ..nc }.check().is_err(), "gated weights cannot be fetched");
        assert!(!DEPTH_SMALL.restricted());
        assert_eq!(DEPTH_SMALL.licence_label(), "Apache-2.0");
        static PLAIN: &[ModelFile] = &[ModelFile { name: "w.bin", url: "http://example.com/w.bin", sha256: "00", bytes: 1 }];
        let unpinned = ModelCard { files: PLAIN, ..DEPTH_SMALL };
        assert!(unpinned.check().is_err());
        static ESCAPE: &[ModelFile] = &[ModelFile {
            name: "../w.bin",
            url: "https://example.com/w.bin",
            sha256: "3152477ce0d8d6978d76b995120de97cb5b928701fd0f817769f59e249a16b70",
            bytes: 1,
        }];
        assert!(ModelCard { files: ESCAPE, ..DEPTH_SMALL }.check().is_err(), "a file name may not leave the model folder");
    }

    #[test]
    fn node_choices_pick_a_card() {
        assert_eq!(for_node_choice("ai.depth", None).map(|c| c.id), Some("depth-small"));
        assert_eq!(for_node_choice("ai.depth", Some(f64::NAN)).map(|c| c.id), Some("depth-small"));
        assert_eq!(for_node_choice("ai.depth", Some(99.0)).map(|c| c.id), Some("depth-small"));
        assert!(for_node_choice("audio.osc", Some(0.0)).is_none());
    }

    #[test]
    fn docs_list_every_card() {
        let doc = include_str!("../../../docs/models.md");
        for c in catalog() {
            assert!(doc.contains(c.id), "docs/models.md lacks {}", c.id);
            assert!(doc.contains(c.licence), "docs/models.md lacks {}'s licence", c.id);
            for f in c.files {
                assert!(doc.contains(f.sha256), "docs/models.md lacks the hash of {}/{}", c.id, f.name);
            }
        }
    }
}
