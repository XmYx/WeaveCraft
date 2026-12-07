//! PosiStageNet (PSN 2), the open protocol stage-tracking and media servers use to share the
//! positions of tracked performers and objects (written from its published specification): data
//! packets with each tracker's position, and info packets with the system's and trackers' names.
//! Everything is little-endian chunks: a 32-bit header holding the chunk id (16 bits), the data
//! length (15 bits) and whether the data is made of sub-chunks (1 bit).

/// PSN's UDP port.
pub const PORT: u16 = 56565;
/// PSN's multicast group.
pub const GROUP: std::net::Ipv4Addr = std::net::Ipv4Addr::new(236, 10, 10, 10);
/// The most trackers one data packet carries (so a packet stays under a common MTU).
pub const MAX_TRACKERS: usize = 40;

const DATA_PACKET: u16 = 0x6755;
const INFO_PACKET: u16 = 0x6756;
const PACKET_HEADER: u16 = 0x0000;
const DATA_TRACKER_LIST: u16 = 0x0001;
const INFO_SYSTEM_NAME: u16 = 0x0001;
const INFO_TRACKER_LIST: u16 = 0x0002;
const TRACKER_POS: u16 = 0x0000;
const TRACKER_STATUS: u16 = 0x0003;
const TRACKER_NAME: u16 = 0x0000;

/// One tracked position.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracker {
    pub id: u16,
    pub pos: [f32; 3],
}

fn chunk(id: u16, sub: bool, data: &[u8]) -> Vec<u8> {
    let len = data.len().min(0x7fff) as u32;
    let head = u32::from(id) | (len << 16) | if sub { 1 << 31 } else { 0 };
    let mut c = head.to_le_bytes().to_vec();
    c.extend(&data[..len as usize]);
    c
}

fn header(timestamp_us: u64, frame: u8) -> Vec<u8> {
    let mut h = timestamp_us.to_le_bytes().to_vec();
    h.extend([2, 3, frame, 1]); // version 2.03, one packet in this frame
    chunk(PACKET_HEADER, false, &h)
}

/// A data packet with `trackers` (at most [`MAX_TRACKERS`]), each valid.
pub fn data_packet(timestamp_us: u64, frame: u8, trackers: &[Tracker]) -> Vec<u8> {
    let mut list = Vec::new();
    for t in trackers.iter().take(MAX_TRACKERS) {
        let mut pos = Vec::with_capacity(12);
        for v in t.pos {
            pos.extend((if v.is_finite() { v } else { 0.0 }).to_le_bytes());
        }
        let mut body = chunk(TRACKER_POS, false, &pos);
        body.extend(chunk(TRACKER_STATUS, false, &1.0f32.to_le_bytes()));
        list.extend(chunk(t.id, true, &body));
    }
    let mut body = header(timestamp_us, frame);
    body.extend(chunk(DATA_TRACKER_LIST, true, &list));
    chunk(DATA_PACKET, true, &body)
}

/// An info packet naming the system and each tracker.
pub fn info_packet(timestamp_us: u64, frame: u8, system: &str, trackers: &[(u16, String)]) -> Vec<u8> {
    let mut list = Vec::new();
    for (id, name) in trackers.iter().take(MAX_TRACKERS) {
        let name: String = name.chars().take(32).collect();
        list.extend(chunk(*id, true, &chunk(TRACKER_NAME, false, name.as_bytes())));
    }
    let mut body = header(timestamp_us, frame);
    let system: String = system.chars().take(64).collect();
    body.extend(chunk(INFO_SYSTEM_NAME, false, system.as_bytes()));
    body.extend(chunk(INFO_TRACKER_LIST, true, &list));
    chunk(INFO_PACKET, true, &body)
}

/// The chunks in `data`: (id, has sub-chunks, data); stops at the first malformed one.
fn chunks(mut data: &[u8]) -> Vec<(u16, bool, &[u8])> {
    let mut out = Vec::new();
    while data.len() >= 4 && out.len() < 1024 {
        let head = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let id = (head & 0xffff) as u16;
        let len = ((head >> 16) & 0x7fff) as usize;
        let sub = head >> 31 == 1;
        let Some(body) = data.get(4..4 + len) else { break };
        out.push((id, sub, body));
        data = &data[4 + len..];
    }
    out
}

/// The trackers in a data packet with a position, valid or not stated; `None` for anything that
/// is not a data packet.
pub fn parse_data(p: &[u8]) -> Option<Vec<Tracker>> {
    let top = chunks(p);
    let (id, sub, body) = *top.first()?;
    if id != DATA_PACKET || !sub {
        return None;
    }
    let mut out = Vec::new();
    for (cid, csub, cbody) in chunks(body) {
        if cid != DATA_TRACKER_LIST || !csub {
            continue;
        }
        for (tid, tsub, tbody) in chunks(cbody) {
            if !tsub {
                continue;
            }
            let (mut pos, mut valid) = (None, true);
            for (fid, _, f) in chunks(tbody) {
                match fid {
                    TRACKER_POS if f.len() >= 12 => {
                        let v = |k: usize| f32::from_le_bytes([f[k], f[k + 1], f[k + 2], f[k + 3]]);
                        pos = Some([v(0), v(4), v(8)]);
                    }
                    TRACKER_STATUS if f.len() >= 4 => valid = f32::from_le_bytes([f[0], f[1], f[2], f[3]]) > 0.0,
                    _ => {}
                }
            }
            if let Some(pos) = pos.filter(|p| valid && p.iter().all(|v| v.is_finite()))
                && out.len() < 1024
            {
                out.push(Tracker { id: tid, pos });
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn data_packets_read_back_and_info_packets_are_not_data() {
        let ts = [Tracker { id: 1, pos: [1.5, -2.0, 0.25] }, Tracker { id: 7, pos: [0.0, 3.0, 1.0] }];
        let p = data_packet(123, 4, &ts);
        assert_eq!(u16::from_le_bytes([p[0], p[1]]), DATA_PACKET);
        assert_eq!(((u32::from_le_bytes([p[0], p[1], p[2], p[3]]) >> 16) & 0x7fff) as usize, p.len() - 4, "the length counts the data only");
        assert_eq!(parse_data(&p).unwrap(), ts);
        let many: Vec<Tracker> = (0..100).map(|k| Tracker { id: k, pos: [0.0; 3] }).collect();
        assert!(data_packet(0, 0, &many).len() < 1500);
        assert!(parse_data(&info_packet(0, 0, "WeaveCraft", &[(1, "lead".into())])).is_none());
    }

    proptest! {
        #[test]
        fn hostile_packets_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
            let _ = parse_data(&bytes);
        }
    }
}
