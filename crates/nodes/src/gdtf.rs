//! Fixture types from GDTF files (General Device Type Format, DIN SPEC 15800, an open standard):
//! a `.gdtf` file is a zip holding `description.xml`, which names the fixture type and lists its
//! DMX modes, each a list of channels with their offsets and what they control.
//!
//! WeaveCraft reads what pixel mapping needs: each mode's footprint (how many DMX channels a
//! fixture takes) and where its red, green, blue, white and dimmer channels sit. Images, models
//! and wheels in the file are not read. Everything in the file is hostile input: the zip and the
//! XML are read with size, entry and nesting limits, and offsets are held to one universe.

use std::path::Path;

/// The largest GDTF file read, in bytes.
pub const MAX_FILE: u64 = 64 << 20;
/// The largest `description.xml` read, in bytes.
const MAX_DESCRIPTION: u64 = 8 << 20;
/// Modes kept per fixture type, and channels per mode.
const MAX_MODES: usize = 64;
const MAX_CHANNELS: usize = 512;

/// One DMX channel of a mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    /// The channel's first (coarse) slot, 0-based from the fixture's address.
    pub offset: usize,
    /// How many slots it takes (2 for a 16-bit channel).
    pub width: usize,
    /// What it controls, as GDTF names it (`Dimmer`, `ColorAdd_R`, `Pan`, …).
    pub attribute: String,
}

/// One DMX mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub name: String,
    /// DMX channels one fixture takes in this mode.
    pub footprint: usize,
    pub channels: Vec<Channel>,
}

/// A fixture type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixtureType {
    pub name: String,
    pub manufacturer: String,
    pub modes: Vec<Mode>,
}

/// Where a fixture's colour channels sit, for pixel mapping: offsets from its address, 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: usize,
    pub red: Option<usize>,
    pub green: Option<usize>,
    pub blue: Option<usize>,
    pub white: Option<usize>,
    pub dimmer: Option<usize>,
}

fn is_attr(a: &str, names: &[&str]) -> bool {
    names.iter().any(|n| a.eq_ignore_ascii_case(n))
}

impl Mode {
    /// The colour layout of a fixture in this mode (the first channel of each colour counts), or
    /// why it cannot be pixel-mapped.
    pub fn layout(&self) -> Result<Layout, String> {
        let find = |names: &[&str]| self.channels.iter().find(|c| is_attr(&c.attribute, names)).map(|c| c.offset);
        let l = Layout {
            width: self.footprint,
            red: find(&["ColorAdd_R", "ColorRGB_Red"]),
            green: find(&["ColorAdd_G", "ColorRGB_Green"]),
            blue: find(&["ColorAdd_B", "ColorRGB_Blue"]),
            white: find(&["ColorAdd_W", "ColorRGB_White"]),
            dimmer: find(&["Dimmer"]),
        };
        if l.width == 0 || l.width > crate::proto::dmx::SLOTS {
            return Err(format!("mode `{}` has no DMX channels", self.name));
        }
        if l.red.is_none() && l.green.is_none() && l.blue.is_none() && l.white.is_none() && l.dimmer.is_none() {
            return Err(format!("mode `{}` has no colour or dimmer channel", self.name));
        }
        Ok(l)
    }
}

impl FixtureType {
    /// The mode `which` names: its number from 1, or its name (case and spaces ignored); the first
    /// mode for an empty `which`.
    pub fn mode(&self, which: &str) -> Option<&Mode> {
        let w = which.trim();
        if w.is_empty() {
            return self.modes.first();
        }
        if let Ok(n) = w.parse::<usize>() {
            return n.checked_sub(1).and_then(|k| self.modes.get(k));
        }
        let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
        self.modes.iter().find(|m| squash(&m.name) == squash(w))
    }
}

/// Reads the fixture type in a `.gdtf` file.
pub fn read_file(path: &Path) -> Result<FixtureType, String> {
    let err = |e: String| format!("{}: {e}", path.display());
    let meta = std::fs::metadata(path).map_err(|e| err(e.to_string()))?;
    if meta.len() > MAX_FILE {
        return Err(err("larger than a GDTF file may be".into()));
    }
    let bytes = std::fs::read(path).map_err(|e| err(e.to_string()))?;
    read_bytes(&bytes).map_err(err)
}

/// Reads the fixture type in a `.gdtf` file's bytes.
pub fn read_bytes(bytes: &[u8]) -> Result<FixtureType, String> {
    let limits = craft_zip::Limits { max_entries: 4096, max_total_bytes: MAX_FILE.saturating_mul(4) };
    let mut a = craft_zip::Archive::open(bytes, limits).map_err(|e| format!("not a GDTF file (not a zip): {e}"))?;
    for i in 0..a.len() {
        let Some(name) = a.entry_name(i).map_err(|e| e.to_string())? else { continue };
        if name.trim_start_matches("./").eq_ignore_ascii_case("description.xml") {
            let xml = a.read_index(i, MAX_DESCRIPTION).map_err(|e| e.to_string())?.ok_or("description.xml could not be read")?;
            return parse_description(&xml);
        }
    }
    Err("not a GDTF file (no description.xml)".into())
}

/// The 0-based first slot and width of an `Offset` attribute (`"1"`, `"1,2"`); `None` for a
/// virtual channel (no offset) or one outside a universe.
fn offset(text: &str) -> Option<(usize, usize)> {
    let nums: Vec<usize> = text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| s.parse::<usize>().ok()).collect::<Option<Vec<_>>>()?;
    let first = *nums.iter().min()?;
    let last = *nums.iter().max()?;
    if first == 0 || last > crate::proto::dmx::SLOTS || nums.len() > 4 {
        return None;
    }
    Some((first - 1, last - first + 1))
}

/// Reads a GDTF `description.xml`.
pub fn parse_description(xml: &[u8]) -> Result<FixtureType, String> {
    let root = craft_xml::parse(xml).map_err(|e| format!("description.xml is not readable XML: {e}"))?;
    let ft = if root.is("FixtureType") { &root } else { root.find("FixtureType").ok_or("description.xml has no FixtureType")? };
    let clean = |s: Option<&str>| s.unwrap_or("").chars().filter(|c| !c.is_control()).take(128).collect::<String>();
    let name = clean(ft.attr("Name").or(ft.attr("LongName")).or(ft.attr("ShortName")));
    let manufacturer = clean(ft.attr("Manufacturer"));
    let mut modes = Vec::new();
    for m in ft.find_all("DMXMode").take(MAX_MODES) {
        let mut channels = Vec::new();
        for c in m.find_all("DMXChannel").take(MAX_CHANNELS) {
            let Some((at, width)) = c.attr("Offset").and_then(offset) else { continue };
            // the attribute is on the first logical channel (or its first channel function)
            let attribute = c
                .find("LogicalChannel")
                .and_then(|l| l.attr("Attribute").or_else(|| l.find("ChannelFunction").and_then(|f| f.attr("Attribute"))))
                .unwrap_or("");
            channels.push(Channel { offset: at, width, attribute: clean(Some(attribute)) });
        }
        let footprint = channels.iter().map(|c| c.offset + c.width).max().unwrap_or(0);
        modes.push(Mode { name: clean(m.attr("Name")), footprint, channels });
    }
    if modes.is_empty() {
        return Err(format!("fixture type `{name}` has no DMX modes"));
    }
    Ok(FixtureType { name, manufacturer, modes })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A small description in the GDTF layout, written for this test: a dimmer, 16-bit pan, then
    /// red, green, blue and white, plus a virtual channel with no offset.
    pub(crate) const DESCRIPTION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<GDTF DataVersion="1.1">
  <FixtureType Name="Test Wash" Manufacturer="WeaveCraft tests" ShortName="TW">
    <DMXModes>
      <DMXMode Name="Standard 8ch" Geometry="Base">
        <DMXChannels>
          <DMXChannel Offset="1" Geometry="Beam"><LogicalChannel Attribute="Dimmer"/></DMXChannel>
          <DMXChannel Offset="2,3" Geometry="Yoke"><LogicalChannel Attribute="Pan"/></DMXChannel>
          <DMXChannel Offset="5" Geometry="Beam"><LogicalChannel Attribute="ColorAdd_R"/></DMXChannel>
          <DMXChannel Offset="6" Geometry="Beam"><LogicalChannel Attribute="ColorAdd_G"/></DMXChannel>
          <DMXChannel Offset="7" Geometry="Beam"><LogicalChannel Attribute="ColorAdd_B"/></DMXChannel>
          <DMXChannel Offset="8" Geometry="Beam"><LogicalChannel><ChannelFunction Attribute="ColorAdd_W"/></LogicalChannel></DMXChannel>
          <DMXChannel Offset="" Geometry="Beam"><LogicalChannel Attribute="Shutter1"/></DMXChannel>
        </DMXChannels>
      </DMXMode>
      <DMXMode Name="Basic 3ch" Geometry="Base">
        <DMXChannels>
          <DMXChannel Offset="1"><LogicalChannel Attribute="ColorRGB_Red"/></DMXChannel>
          <DMXChannel Offset="2"><LogicalChannel Attribute="ColorRGB_Green"/></DMXChannel>
          <DMXChannel Offset="3"><LogicalChannel Attribute="ColorRGB_Blue"/></DMXChannel>
        </DMXChannels>
      </DMXMode>
    </DMXModes>
  </FixtureType>
</GDTF>"#;

    pub(crate) fn gdtf_bytes() -> Vec<u8> {
        let mut z = craft_zip::Writer::new();
        z.add("description.xml", DESCRIPTION.as_bytes(), craft_zip::Compression::Deflated).unwrap();
        z.finish().unwrap()
    }

    #[test]
    fn a_gdtf_file_gives_modes_and_colour_layouts() {
        let ft = read_bytes(&gdtf_bytes()).unwrap();
        assert_eq!((ft.name.as_str(), ft.modes.len()), ("Test Wash", 2));
        let m = ft.mode("").unwrap();
        assert_eq!(m.footprint, 8, "the virtual channel takes no slot");
        let l = m.layout().unwrap();
        assert_eq!((l.dimmer, l.red, l.green, l.blue, l.white), (Some(0), Some(4), Some(5), Some(6), Some(7)));
        assert_eq!(ft.mode("2").unwrap().layout().unwrap().width, 3);
        assert_eq!(ft.mode("basic3CH").map(|m| m.name.as_str()), Some("Basic 3ch"));
        assert!(ft.mode("9").is_none() && ft.mode("nope").is_none());
        assert!(read_bytes(b"not a zip").unwrap_err().contains("zip"));
        assert!(parse_description(b"<GDTF><FixtureType Name='x'/></GDTF>").unwrap_err().contains("no DMX modes"));
    }

    proptest! {
        #[test]
        fn hostile_descriptions_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400), off in "[0-9,]{0,12}") {
            let _ = parse_description(&bytes);
            let _ = read_bytes(&bytes);
            let _ = offset(&off);
        }
    }
}
