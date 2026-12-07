//! DMX512 levels over the network: the ArtDmx packet of Art-Net 4 and the data packet of ANSI
//! E1.31 (streaming ACN, "sACN"), both from their published specifications, plus helpers that
//! turn a picture into fixture levels (pixel mapping); RDM device discovery through Art-Net
//! (ArtTodRequest and ArtTodData); and the "send DMX" message of the widely used USB DMX widget
//! serial protocol (start byte 0x7E, label 6, length, the levels after a null start code, end
//! byte 0xE7), from its published API description.

/// Slots in one DMX universe.
pub const SLOTS: usize = 512;
/// Art-Net's UDP port.
pub const ARTNET_PORT: u16 = 6454;
/// E1.31's UDP port.
pub const SACN_PORT: u16 = 5568;
/// The highest Art-Net port-address (15 bits).
pub const ARTNET_MAX_UNIVERSE: u16 = 0x7fff;
/// E1.31's universe range.
pub const SACN_UNIVERSES: std::ops::RangeInclusive<u16> = 1..=63_999;

const ACN_ID: [u8; 12] = [0x41, 0x53, 0x43, 0x2d, 0x45, 0x31, 0x2e, 0x31, 0x37, 0x00, 0x00, 0x00];

/// An ArtDmx packet carrying `data` (cut to 512 slots, padded to an even count of at least 2) to
/// the 15-bit port-address `universe`, with sequence number `seq` (0 turns sequencing off).
pub fn artnet(universe: u16, seq: u8, data: &[u8]) -> Vec<u8> {
    let n = data.len().min(SLOTS);
    let len = (n.max(2) + 1) & !1;
    let universe = universe & ARTNET_MAX_UNIVERSE;
    let mut p = Vec::with_capacity(18 + len);
    p.extend(b"Art-Net\0");
    p.extend(0x5000u16.to_le_bytes()); // OpDmx, little-endian
    p.extend([0, 14]); // protocol version 14, high byte first
    p.push(seq);
    p.push(0); // physical input port: informational
    p.push((universe & 0xff) as u8); // SubUni
    p.push((universe >> 8) as u8); // Net
    p.extend((len as u16).to_be_bytes());
    p.extend(&data[..n]);
    p.resize(18 + len, 0);
    p
}

/// The universe and levels of an ArtDmx packet, or `None` for anything else.
pub fn parse_artnet(p: &[u8]) -> Option<(u16, Vec<u8>)> {
    if p.len() < 18 || !p.starts_with(b"Art-Net\0") || p.get(8..10)? != [0x00, 0x50] {
        return None;
    }
    let universe = u16::from(p[14]) | (u16::from(p[15] & 0x7f) << 8);
    let len = usize::from(u16::from_be_bytes([p[16], p[17]])).min(SLOTS);
    Some((universe, p.get(18..18 + len)?.to_vec()))
}

/// An E1.31 data packet: `data` (cut to 512 slots) after a null start code, for `universe`
/// (held to 1..=63999), from source `cid` named `name`, at `priority` (0..=200) with sequence
/// number `seq`.
pub fn sacn(universe: u16, seq: u8, priority: u8, cid: [u8; 16], name: &str, data: &[u8]) -> Vec<u8> {
    let n = data.len().min(SLOTS);
    let total = 126 + n;
    let flags_len = |from: usize| (0x7000u16 | ((total - from) as u16 & 0x0fff)).to_be_bytes();
    let mut p = Vec::with_capacity(total);
    // root layer
    p.extend(0x0010u16.to_be_bytes());
    p.extend(0u16.to_be_bytes());
    p.extend(ACN_ID);
    p.extend(flags_len(16));
    p.extend(4u32.to_be_bytes()); // VECTOR_ROOT_E131_DATA
    p.extend(cid);
    // framing layer
    p.extend(flags_len(38));
    p.extend(2u32.to_be_bytes()); // VECTOR_E131_DATA_PACKET
    let mut source = [0u8; 64];
    for (d, s) in source.iter_mut().zip(name.bytes().filter(|b| *b != 0).take(63)) {
        *d = s;
    }
    p.extend(source);
    p.push(priority.min(200));
    p.extend(0u16.to_be_bytes()); // no synchronization universe
    p.push(seq);
    p.push(0); // options
    p.extend(universe.clamp(*SACN_UNIVERSES.start(), *SACN_UNIVERSES.end()).to_be_bytes());
    // DMP layer
    p.extend(flags_len(115));
    p.push(0x02); // VECTOR_DMP_SET_PROPERTY
    p.push(0xa1); // address and data type
    p.extend(0u16.to_be_bytes()); // first property address
    p.extend(1u16.to_be_bytes()); // address increment
    p.extend(((n + 1) as u16).to_be_bytes());
    p.push(0); // null start code
    p.extend(&data[..n]);
    p
}

/// The universe and levels of an E1.31 data packet with a null start code, or `None`.
pub fn parse_sacn(p: &[u8]) -> Option<(u16, Vec<u8>)> {
    if p.len() < 126 || p.get(4..16)? != ACN_ID || p.get(18..22)? != [0, 0, 0, 4] || p.get(40..44)? != [0, 0, 0, 2] || p[117] != 0x02 {
        return None;
    }
    let universe = u16::from_be_bytes([p[113], p[114]]);
    let count = usize::from(u16::from_be_bytes([p[123], p[124]]));
    if count == 0 || p[125] != 0 {
        return None;
    }
    let n = (count - 1).min(SLOTS);
    Some((universe, p.get(126..126 + n)?.to_vec()))
}

/// The multicast group E1.31 sends `universe` to.
pub fn sacn_multicast(universe: u16) -> std::net::Ipv4Addr {
    let [hi, lo] = universe.to_be_bytes();
    std::net::Ipv4Addr::new(239, 255, hi, lo)
}

/// The order a fixture takes its three colour channels in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Rgb,
    Grb,
    Bgr,
}

/// Levels for a grid of `across` × `rows` RGB fixtures sampled from `pick(u, v)` (each 0..1,
/// returning linear 0..1 colour), written from slot `start` (0-based), wired row by row or
/// snaking (every other row reversed). Fixtures past slot 512 are left out.
pub fn pixel_map(
    across: usize,
    rows: usize,
    snake: bool,
    order: Order,
    start: usize,
    mut pick: impl FnMut(f32, f32) -> [f32; 3],
    out: &mut [u8; SLOTS],
) -> usize {
    let mut written = 0;
    for r in 0..rows {
        for c in 0..across {
            let col = if snake && r % 2 == 1 { across - 1 - c } else { c };
            let u = (col as f32 + 0.5) / across.max(1) as f32;
            let v = (r as f32 + 0.5) / rows.max(1) as f32;
            let rgb = pick(u, v);
            let ch = match order {
                Order::Rgb => rgb,
                Order::Grb => [rgb[1], rgb[0], rgb[2]],
                Order::Bgr => [rgb[2], rgb[1], rgb[0]],
            };
            let at = start + (r * across + c) * 3;
            let Some(slots) = out.get_mut(at..at + 3) else { return written };
            for (s, x) in slots.iter_mut().zip(ch) {
                *s = level(x);
            }
            written += 1;
        }
    }
    written
}

/// A 0..1 level as a DMX value; non-finite is 0.
pub fn level(x: f32) -> u8 {
    if x.is_finite() { (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8 } else { 0 }
}

/// A USB DMX widget's "send DMX" message (label 6) carrying `data` (cut to 512 slots) after a
/// null start code.
pub fn usb_widget_frame(data: &[u8]) -> Vec<u8> {
    let n = data.len().min(SLOTS);
    let len = (n + 1) as u16;
    let mut p = Vec::with_capacity(n + 6);
    p.extend([0x7E, 6]);
    p.extend(len.to_le_bytes());
    p.push(0); // null start code
    p.extend(&data[..n]);
    p.push(0xE7);
    p
}

/// The levels in a USB DMX widget "send DMX" message, or `None` for anything else.
pub fn parse_usb_widget_frame(p: &[u8]) -> Option<Vec<u8>> {
    if p.len() < 6 || p[0] != 0x7E || p[1] != 6 {
        return None;
    }
    let len = usize::from(u16::from_le_bytes([p[2], p[3]]));
    if len == 0 || len > SLOTS + 1 || p.get(4 + len) != Some(&0xE7) || p[4] != 0 {
        return None;
    }
    Some(p.get(5..4 + len)?.to_vec())
}

/// An RDM device's unique id: manufacturer (2 bytes) and device (4 bytes).
pub type Uid = [u8; 6];

/// An ArtTodRequest: asks the Art-Net nodes on port-address `universe` for their full table of
/// RDM devices.
pub fn art_tod_request(universe: u16) -> Vec<u8> {
    let u = universe & ARTNET_MAX_UNIVERSE;
    let mut p = Vec::with_capacity(56);
    p.extend(b"Art-Net\0");
    p.extend(0x8000u16.to_le_bytes()); // OpTodRequest
    p.extend([0, 14]);
    p.extend([0; 2]); // filler
    p.extend([0; 7]); // spare
    p.push((u >> 8) as u8); // Net
    p.push(0); // Command: TodFull
    p.push(1); // AdCount
    let mut address = [0u8; 32];
    address[0] = (u & 0xff) as u8;
    p.extend(address);
    p
}

/// What an ArtTodData packet says: the port-address it answers for, how many devices the node
/// has in all, and the ones in this packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodData {
    pub universe: u16,
    pub total: u16,
    pub uids: Vec<Uid>,
}

/// An ArtTodData packet listing `uids` (at most 200) for `universe`, as a node sends it.
pub fn art_tod_data(universe: u16, total: u16, uids: &[Uid]) -> Vec<u8> {
    let u = universe & ARTNET_MAX_UNIVERSE;
    let uids = &uids[..uids.len().min(200)];
    let mut p = Vec::with_capacity(28 + uids.len() * 6);
    p.extend(b"Art-Net\0");
    p.extend(0x8100u16.to_le_bytes()); // OpTodData
    p.extend([0, 14]);
    p.push(1); // RDM version: standard
    p.push(1); // port
    p.extend([0; 6]); // spare
    p.push(1); // bind index
    p.push((u >> 8) as u8); // Net
    p.push(0); // CommandResponse: TodFull
    p.push((u & 0xff) as u8); // Address
    p.extend(total.to_be_bytes());
    p.push(0); // block count
    p.push(uids.len() as u8);
    for id in uids {
        p.extend(id);
    }
    p
}

/// Reads an ArtTodData packet; `None` for anything else or anything malformed.
pub fn parse_art_tod_data(p: &[u8]) -> Option<TodData> {
    if p.len() < 28 || !p.starts_with(b"Art-Net\0") || p.get(8..10)? != [0x00, 0x81] {
        return None;
    }
    let universe = (u16::from(p[21] & 0x7f) << 8) | u16::from(p[23]);
    let total = u16::from_be_bytes([p[24], p[25]]);
    let count = usize::from(p[27]);
    let ids = p.get(28..28 + count * 6)?;
    let uids = ids.as_chunks::<6>().0.to_vec();
    Some(TodData { universe, total, uids })
}

/// A device id as RDM writes it: `MMMM:DDDDDDDD` in hexadecimal.
pub fn uid_text(id: &Uid) -> String {
    format!("{:02X}{:02X}:{:02X}{:02X}{:02X}{:02X}", id[0], id[1], id[2], id[3], id[4], id[5])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artnet_packets_follow_the_layout() {
        let p = artnet(0x1234, 9, &[10, 20, 30]);
        assert_eq!(&p[..8], b"Art-Net\0");
        assert_eq!(p[8..10], [0x00, 0x50]);
        assert_eq!(p[12], 9);
        // an odd count is padded to an even length
        assert_eq!(u16::from_be_bytes([p[16], p[17]]), 4);
        assert_eq!(parse_artnet(&p), Some((0x1234, vec![10, 20, 30, 0])));
        assert_eq!(artnet(1, 0, &[1u8; 900]).len(), 18 + SLOTS);
    }

    #[test]
    fn sacn_packets_follow_the_layout() {
        let data: Vec<u8> = (0..=255).chain(0..=255).collect();
        let p = sacn(7, 3, 100, [1; 16], "WeaveCraft", &data);
        assert_eq!(p.len(), 638);
        // root, framing and DMP lengths count from their own start
        assert_eq!(u16::from_be_bytes([p[16], p[17]]) & 0x0fff, 638 - 16);
        assert_eq!(u16::from_be_bytes([p[38], p[39]]) & 0x0fff, 638 - 38);
        assert_eq!(u16::from_be_bytes([p[115], p[116]]) & 0x0fff, 638 - 115);
        assert_eq!(&p[44..54], b"WeaveCraft");
        assert_eq!(parse_sacn(&p), Some((7, data)));
        assert_eq!(sacn_multicast(0x0102), std::net::Ipv4Addr::new(239, 255, 1, 2));
    }

    #[test]
    fn usb_widget_frames_and_rdm_tables_read_back() {
        let f = usb_widget_frame(&[1, 2, 3]);
        assert_eq!(f, [0x7E, 6, 4, 0, 0, 1, 2, 3, 0xE7]);
        assert_eq!(parse_usb_widget_frame(&f), Some(vec![1, 2, 3]));
        assert_eq!(usb_widget_frame(&[9; 700]).len(), SLOTS + 6);
        let q = art_tod_request(0x0203);
        assert_eq!((q.len(), &q[8..10], q[21], q[23], q[24]), (56, &[0x00, 0x80][..], 2, 1, 3));
        let ids = [[0x12, 0x34, 0, 0, 0, 1], [0x12, 0x34, 0, 0, 0, 2]];
        let d = parse_art_tod_data(&art_tod_data(0x0203, 2, &ids)).unwrap();
        assert_eq!((d.universe, d.total, d.uids.as_slice()), (0x0203, 2, &ids[..]));
        assert_eq!(uid_text(&ids[1]), "1234:00000002");
        // a packet that claims more devices than it holds is refused
        let mut bad = art_tod_data(1, 2, &ids);
        bad[27] = 9;
        assert!(parse_art_tod_data(&bad).is_none() && parse_usb_widget_frame(&[0x7E, 6, 9, 0, 0, 0xE7]).is_none());
    }

    #[test]
    fn hostile_packets_are_refused() {
        assert!(parse_artnet(b"Art-Net\0").is_none() && parse_sacn(&[0; 200]).is_none());
        let mut p = artnet(1, 0, &[1, 2]);
        p[17] = 200; // claims more than it holds
        assert!(parse_artnet(&p).is_none());
        let mut s = sacn(1, 0, 100, [0; 16], "x", &[5; 4]);
        s[123] = 0xff;
        s[124] = 0xff;
        assert!(parse_sacn(&s).is_none());
    }

    #[test]
    fn a_picture_maps_onto_fixtures() {
        let mut out = [0u8; SLOTS];
        // left half red, right half blue; a snaking second row runs right to left
        let pick = |u: f32, _v: f32| if u < 0.5 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] };
        assert_eq!(pixel_map(2, 2, true, Order::Rgb, 0, pick, &mut out), 4);
        assert_eq!(out[..6], [255, 0, 0, 0, 0, 255]);
        assert_eq!(out[6..12], [0, 0, 255, 255, 0, 0]);
        // fixtures past the universe's end are dropped, not written out of bounds
        assert!(pixel_map(200, 1, false, Order::Grb, 500, pick, &mut out) < 200);
    }
}
