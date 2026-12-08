//! Scenes from MVR files (My Virtual Rig, the open scene exchange format of DIN SPEC 15801): a
//! zip holding `GeneralSceneDescription.xml`, which places each fixture with its DMX address and
//! position, and the GDTF files of its fixture types.
//!
//! WeaveCraft reads what pixel mapping needs: each fixture's address, its position seen from
//! above (made into a point on the picture) and its GDTF mode's colour layout. The fixture patch
//! takes a scene with one line, `mvr FILE` ([`crate::pixelmap`]).

use std::path::Path;

use crate::gdtf::{self, Layout};

/// The largest MVR file read, in bytes.
pub const MAX_FILE: u64 = 256 << 20;
const MAX_DESCRIPTION: u64 = 32 << 20;
/// Fixtures kept per scene.
pub const MAX_FIXTURES: usize = 4096;

/// One fixture of a scene, placed for pixel mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub name: String,
    /// The universe (as the scene numbers it, from 1) and the 0-based first channel.
    pub universe: u16,
    pub channel: usize,
    /// Where it sits on the picture (0..1 each), from its position seen from above.
    pub u: f32,
    pub v: f32,
    /// Its colour layout, or why it has none.
    pub layout: Result<Layout, String>,
}

/// The universe (from 1) and 0-based channel of an MVR address: an absolute address from 1
/// (`1025` is universe 3, channel 1) or `universe.channel`.
fn address(text: &str) -> Option<(u16, usize)> {
    let t = text.trim();
    let (u, c) = match t.split_once('.') {
        Some((u, c)) => (u.parse::<u32>().ok()?, c.parse::<u32>().ok()?),
        None => {
            let a = t.parse::<u32>().ok()?.checked_sub(1)?;
            (a / 512 + 1, a % 512 + 1)
        }
    };
    if !(1..=512).contains(&c) || u == 0 || u > 32_767 {
        return None;
    }
    Some((u as u16, (c - 1) as usize))
}

/// The translation of an MVR matrix (`{..}{..}{..}{x,y,z}`, millimetres), in metres.
fn translation(text: &str) -> Option<[f32; 3]> {
    let groups: Vec<&str> = text.split('{').map(|g| g.trim().trim_end_matches('}')).filter(|g| !g.is_empty()).collect();
    let last = groups.get(3)?;
    let v: Vec<f32> = last.split(',').map(|x| x.trim().parse::<f32>().ok()).collect::<Option<Vec<_>>>()?;
    match v.as_slice() {
        [x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => Some([x / 1000.0, y / 1000.0, z / 1000.0]),
        _ => None,
    }
}

/// Reads the fixtures of an MVR file.
pub fn read_file(path: &Path) -> Result<Vec<Placed>, String> {
    let err = |e: String| format!("{}: {e}", path.display());
    let meta = std::fs::metadata(path).map_err(|e| err(e.to_string()))?;
    if meta.len() > MAX_FILE {
        return Err(err("larger than an MVR file may be".into()));
    }
    let bytes = std::fs::read(path).map_err(|e| err(e.to_string()))?;
    read_bytes(&bytes).map_err(err)
}

/// Reads the fixtures of an MVR file's bytes.
pub fn read_bytes(bytes: &[u8]) -> Result<Vec<Placed>, String> {
    let limits = craft_zip::Limits { max_entries: 8192, max_total_bytes: MAX_FILE.saturating_mul(4) };
    let mut a = craft_zip::Archive::open(bytes, limits).map_err(|e| format!("not an MVR file (not a zip): {e}"))?;
    let mut names = Vec::new();
    for i in 0..a.len() {
        names.push(a.entry_name(i).map_err(|e| e.to_string())?.unwrap_or_default());
    }
    let find = |n: &str| names.iter().position(|x| x.trim_start_matches("./").eq_ignore_ascii_case(n));
    let at = find("GeneralSceneDescription.xml").ok_or("not an MVR file (no GeneralSceneDescription.xml)")?;
    let xml = a.read_index(at, MAX_DESCRIPTION).map_err(|e| e.to_string())?.ok_or("the scene description could not be read")?;
    let root = craft_xml::parse(&xml).map_err(|e| format!("the scene description is not readable XML: {e}"))?;
    // fixture types, each read once from the zip
    let mut types: Vec<(String, Result<gdtf::FixtureType, String>)> = Vec::new();
    let mut found = Vec::new();
    let mut places = Vec::new();
    for f in root.find_all("Fixture").take(MAX_FIXTURES) {
        let text = |n: &str| f.child(n).map(|c| c.text().trim().chars().filter(|c| !c.is_control()).take(256).collect::<String>()).unwrap_or_default();
        let name = f.attr("name").or(f.attr("Name")).unwrap_or("").chars().filter(|c| !c.is_control()).take(64).collect::<String>();
        let Some((universe, channel)) = f.find("Address").and_then(|x| address(&x.text())) else { continue };
        let pos = f.child("Matrix").and_then(|m| translation(&m.text())).unwrap_or([0.0; 3]);
        let mut spec = text("GDTFSpec");
        if !spec.is_empty() && !spec.to_ascii_lowercase().ends_with(".gdtf") {
            spec.push_str(".gdtf");
        }
        if !types.iter().any(|(s, _)| *s == spec) && types.len() < 256 {
            let ft = match find(&spec) {
                Some(k) => match a.read_index(k, gdtf::MAX_FILE) {
                    Ok(Some(b)) => gdtf::read_bytes(&b),
                    _ => Err(format!("{spec} could not be read")),
                },
                None => Err(format!("the scene does not hold {spec}")),
            };
            types.push((spec.clone(), ft));
        }
        let mode = text("GDTFMode");
        let layout = match types.iter().find(|(s, _)| *s == spec).map(|(_, t)| t) {
            Some(Ok(ft)) => ft.mode(&mode).ok_or_else(|| format!("{spec} has no mode `{mode}`")).and_then(gdtf::Mode::layout),
            Some(Err(e)) => Err(e.clone()),
            None => Err("too many fixture types".into()),
        };
        places.push(pos);
        found.push((name, universe, channel, layout));
    }
    if found.is_empty() {
        return Err("the scene has no patched fixtures".into());
    }
    // seen from above: x to the right, y away from the audience (up on the picture)
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in &places {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let span = |k: usize| (hi[k] - lo[k]).max(1e-6);
    Ok(found
        .into_iter()
        .zip(places)
        .map(|((name, universe, channel, layout), p)| {
            let u = if hi[0] > lo[0] { (p[0] - lo[0]) / span(0) } else { 0.5 };
            let v = if hi[1] > lo[1] { 1.0 - (p[1] - lo[1]) / span(1) } else { 0.5 };
            Placed { name, universe, channel, u, v, layout }
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A scene written for this test: two fixtures of the test GDTF type, one far left and one
    /// far right, the second on universe 2; a third names a type the scene does not hold.
    const SCENE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<GeneralSceneDescription verMajor="1" verMinor="6">
  <Scene><Layers><Layer name="Stage"><ChildList>
    <Fixture name="Left wash"><Matrix>{1,0,0}{0,1,0}{0,0,1}{-2000,0,3000}</Matrix>
      <GDTFSpec>Test Wash.gdtf</GDTFSpec><GDTFMode>Standard 8ch</GDTFMode>
      <Addresses><Address break="0">1</Address></Addresses></Fixture>
    <Fixture name="Right wash"><Matrix>{1,0,0}{0,1,0}{0,0,1}{2000,1000,3000}</Matrix>
      <GDTFSpec>Test Wash</GDTFSpec><GDTFMode>Basic 3ch</GDTFMode>
      <Addresses><Address break="0">2.11</Address></Addresses></Fixture>
    <Fixture name="Mystery"><GDTFSpec>Other.gdtf</GDTFSpec><Addresses><Address break="0">20</Address></Addresses></Fixture>
  </ChildList></Layer></Layers></Scene>
</GeneralSceneDescription>"#;

    pub(crate) fn mvr_bytes() -> Vec<u8> {
        let mut z = craft_zip::Writer::new();
        z.add("GeneralSceneDescription.xml", SCENE.as_bytes(), craft_zip::Compression::Deflated).unwrap();
        z.add("Test Wash.gdtf", &crate::gdtf::tests::gdtf_bytes(), craft_zip::Compression::Stored).unwrap();
        z.finish().unwrap()
    }

    #[test]
    fn a_scene_places_its_fixtures_by_address_and_position() {
        let f = read_bytes(&mvr_bytes()).unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!((f[0].universe, f[0].channel, f[0].u), (1, 0, 0.0));
        assert_eq!((f[1].universe, f[1].channel, f[1].u, f[1].v), (2, 10, 1.0, 0.0));
        assert!(f[0].v > f[1].v, "further from the audience is higher on the picture");
        assert_eq!(f[0].layout.as_ref().unwrap().width, 8);
        assert_eq!(f[1].layout.as_ref().unwrap().width, 3);
        assert!(f[2].layout.as_ref().unwrap_err().contains("Other.gdtf"));
        assert_eq!(address("1025"), Some((3, 0)));
        assert_eq!(address("0"), None);
        assert_eq!(translation("{1,0,0}{0,1,0}{0,0,1}{500,-250,0}"), Some([0.5, -0.25, 0.0]));
    }

    proptest! {
        #[test]
        fn hostile_scenes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400), a in "[0-9.]{0,10}", m in "[{}0-9,.-]{0,40}") {
            let _ = read_bytes(&bytes);
            let _ = address(&a);
            let _ = translation(&m);
        }
    }
}
