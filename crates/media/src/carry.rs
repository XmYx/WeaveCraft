//! Outputs that carry the graph that made them. A rendered PNG holds the document in an `iTXt`
//! chunk and a WAV in a `wvcf` chunk, both the whole `.weave` file; [`extract_document`] reads it
//! back from either (or from a plain `.weave` file), so dropping a render on the canvas restores
//! the patch. Every chunk walk is bounded by the bytes it was given; nothing here panics on a
//! damaged file.

use weavecraft_core::limits;
use weavecraft_graph::Document;

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// The PNG text keyword the graph is stored under.
pub const KEYWORD: &str = "weavecraft";
/// The RIFF chunk id the graph is stored under in WAV files.
pub const WAV_CHUNK: [u8; 4] = *b"wvcf";

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum CarryError {
    #[error("this file does not carry a WeaveCraft graph")]
    NoGraph,
    #[error("the graph in this file is damaged: {0}")]
    Damaged(String),
}

const fn make_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
}

static TABLE: [u32; 256] = make_table();

/// The CRC-32 PNG chunks use, over `parts` taken as one run of bytes.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for part in parts {
        for b in *part {
            let idx = ((c ^ u32::from(*b)) & 0xFF) as usize;
            c = TABLE.get(idx).copied().unwrap_or(0) ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Calls `f(start, type, data)` for each chunk until it returns `false` or the file ends.
fn each_png_chunk(png: &[u8], mut f: impl FnMut(usize, &[u8], &[u8]) -> bool) {
    if png.get(..8) != Some(&PNG_SIG[..]) {
        return;
    }
    let mut at = 8usize;
    while let Some(len) = be32(png, at) {
        let len = len as usize;
        let (Some(kind), Some(data)) = (png.get(at + 4..at + 8), png.get(at + 8..at + 8usize.saturating_add(len))) else { return };
        if !f(at, kind, data) {
            return;
        }
        at = at.saturating_add(12).saturating_add(len);
    }
}

/// `png` with `payload` stored in an uncompressed `iTXt` chunk before `IEND`. `None` when `png`
/// is not a PNG.
pub fn png_with_payload(png: &[u8], payload: &[u8]) -> Option<Vec<u8>> {
    let mut iend = None;
    each_png_chunk(png, |at, kind, _| {
        if kind == b"IEND" {
            iend = Some(at);
            false
        } else {
            true
        }
    });
    let iend = iend?;
    let mut data = Vec::with_capacity(payload.len() + 32);
    data.extend_from_slice(KEYWORD.as_bytes());
    data.extend_from_slice(&[0, 0, 0, 0, 0]); // end of keyword, not compressed, method, empty language, empty translated keyword
    data.extend_from_slice(payload);
    let len = u32::try_from(data.len()).ok()?;
    let mut out = Vec::with_capacity(png.len() + data.len() + 12);
    out.extend_from_slice(png.get(..iend)?);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(b"iTXt");
    out.extend_from_slice(&data);
    out.extend_from_slice(&crc32(&[b"iTXt", &data]).to_be_bytes());
    out.extend_from_slice(png.get(iend..)?);
    Some(out)
}

/// The payload [`png_with_payload`] stored, if any.
pub fn png_payload(png: &[u8]) -> Option<Vec<u8>> {
    let mut found = None;
    each_png_chunk(png, |_, kind, data| {
        if kind == b"iTXt"
            && let Some(rest) = data.strip_prefix(KEYWORD.as_bytes())
            && rest.len() >= 5
            && rest.first() == Some(&0)
            && rest.get(1) == Some(&0)
        {
            found = rest.get(5..).map(<[u8]>::to_vec);
            return false;
        }
        true
    });
    found
}

/// Calls `f(start, id, data)` for each chunk of a RIFF/WAVE file.
fn each_riff_chunk(wav: &[u8], mut f: impl FnMut(usize, &[u8], &[u8]) -> bool) {
    if wav.get(..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return;
    }
    let mut at = 12usize;
    while let (Some(id), Some(len)) = (wav.get(at..at + 4), le32(wav, at + 4)) {
        let len = len as usize;
        let end = (at + 8).saturating_add(len).min(wav.len());
        let Some(data) = wav.get(at + 8..end) else { return };
        if !f(at, id, data) {
            return;
        }
        at = at.saturating_add(8).saturating_add(len).saturating_add(len & 1);
    }
}

/// `wav` with one more chunk at the end; the RIFF size is corrected. `None` when `wav` is not
/// RIFF/WAVE or the result would not fit.
pub fn append_riff_chunk(wav: &[u8], id: &[u8; 4], data: &[u8]) -> Option<Vec<u8>> {
    if wav.get(..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return None;
    }
    let mut out = wav.to_vec();
    if out.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(id);
    out.extend_from_slice(&u32::try_from(data.len()).ok()?.to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    let riff = u32::try_from(out.len().checked_sub(8)?).ok()?;
    out.get_mut(4..8)?.copy_from_slice(&riff.to_le_bytes());
    Some(out)
}

/// The data of the first chunk called `id`.
pub fn riff_chunk(wav: &[u8], id: &[u8; 4]) -> Option<Vec<u8>> {
    let mut found = None;
    each_riff_chunk(wav, |_, cid, data| {
        if cid == id {
            found = Some(data.to_vec());
            false
        } else {
            true
        }
    });
    found
}

/// `png` with `doc` stored in it.
pub fn embed_in_png(png: &[u8], doc: &Document) -> Option<Vec<u8>> {
    png_with_payload(png, &weavecraft_format::to_bytes(doc).ok()?)
}

/// `wav` with `doc` stored in it.
pub fn embed_in_wav(wav: &[u8], doc: &Document) -> Option<Vec<u8>> {
    append_riff_chunk(wav, &WAV_CHUNK, &weavecraft_format::to_bytes(doc).ok()?)
}

/// The document a file carries: a PNG or WAV that a WeaveCraft render wrote, or a `.weave` file.
pub fn extract_document(bytes: &[u8]) -> Result<Document, CarryError> {
    if bytes.len() > limits::MAX_FILE_BYTES {
        return Err(CarryError::Damaged("too large".into()));
    }
    let payload = if bytes.starts_with(&PNG_SIG) {
        png_payload(bytes)
    } else if bytes.starts_with(b"RIFF") {
        riff_chunk(bytes, &WAV_CHUNK)
    } else if bytes.first() == Some(&b'{') {
        Some(bytes.to_vec())
    } else {
        None
    };
    let payload = payload.ok_or(CarryError::NoGraph)?;
    weavecraft_format::from_bytes(&payload).map_err(|e| CarryError::Damaged(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn tiny_png() -> Vec<u8> {
        let mut v = Vec::new();
        craft_png::write_8bit(&mut v, 2, 2, craft_png::Layout::Rgba, &[255; 16]).unwrap();
        v
    }

    fn tiny_wav() -> Vec<u8> {
        craft_audio::pcm_export::write_wav(&[0.0, 0.5, -0.5, 0.25], 1, 48_000, craft_audio::pcm_export::SampleFormat::Float32).unwrap()
    }

    #[test]
    fn crc32_matches_the_known_check_value() {
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
    }

    #[test]
    fn a_png_carries_its_graph_and_stays_a_valid_png() {
        let doc = template("synth").unwrap();
        let png = embed_in_png(&tiny_png(), &doc).unwrap();
        assert!(png.len() > tiny_png().len());
        let img = chunks_are_sound(&png);
        assert!(img, "the PNG is still well formed");
        assert_eq!(extract_document(&png).unwrap(), doc);
    }

    // Walks the chunks: first IHDR, last IEND, every CRC right, and ours in between.
    fn chunks_are_sound(png: &[u8]) -> bool {
        let mut kinds = Vec::new();
        let mut crc_ok = true;
        each_png_chunk(png, |at, kind, data| {
            kinds.push(String::from_utf8_lossy(kind).into_owned());
            let stored = be32(png, at + 8 + data.len()).unwrap_or(0);
            crc_ok &= stored == crc32(&[kind, data]);
            true
        });
        crc_ok && kinds.first().map(String::as_str) == Some("IHDR") && kinds.last().map(String::as_str) == Some("IEND") && kinds.iter().any(|k| k == "iTXt")
    }

    #[test]
    fn a_wav_carries_its_graph_and_keeps_its_size_field_right() {
        let doc = template("foley").unwrap();
        let wav = embed_in_wav(&tiny_wav(), &doc).unwrap();
        assert_eq!(le32(&wav, 4).unwrap() as usize, wav.len() - 8);
        assert_eq!(extract_document(&wav).unwrap(), doc);
        // the sound is still where it was
        assert_eq!(riff_chunk(&wav, b"data"), riff_chunk(&tiny_wav(), b"data"));
    }

    #[test]
    fn a_weave_file_is_a_document_too() {
        let doc = template("visuals").unwrap();
        assert_eq!(extract_document(&weavecraft_format::to_bytes(&doc).unwrap()).unwrap(), doc);
    }

    #[test]
    fn files_without_a_graph_say_so() {
        assert_eq!(extract_document(&tiny_png()), Err(CarryError::NoGraph));
        assert_eq!(extract_document(&tiny_wav()), Err(CarryError::NoGraph));
        assert_eq!(extract_document(b"hello"), Err(CarryError::NoGraph));
        assert_eq!(extract_document(b""), Err(CarryError::NoGraph));
        assert!(png_with_payload(b"not a png", b"x").is_none());
        assert!(append_riff_chunk(b"RIFF", b"wvcf", b"x").is_none());
    }

    #[test]
    fn damaged_carriers_are_errors_not_panics() {
        let doc = template("synth").unwrap();
        let png = embed_in_png(&tiny_png(), &doc).unwrap();
        let wav = embed_in_wav(&tiny_wav(), &doc).unwrap();
        for full in [png, wav] {
            for cut in (0..full.len()).step_by(7) {
                let _ = extract_document(&full[..cut]);
            }
            let mut flipped = full.clone();
            for i in (20..flipped.len()).step_by(5) {
                flipped[i] ^= 0x5A;
                let _ = extract_document(&flipped);
            }
        }
        let junk = png_with_payload(&tiny_png(), b"{\"format\":\"nope\"}").unwrap();
        assert!(matches!(extract_document(&junk), Err(CarryError::Damaged(_))));
    }
}
