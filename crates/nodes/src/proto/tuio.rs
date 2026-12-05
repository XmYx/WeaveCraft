//! TUIO 1.1 multitouch over OSC, from the published protocol description: the `/tuio/2Dcur`
//! (fingers) and `/tuio/2Dobj` (tagged objects) profiles, with `alive` lists that end touches
//! and `set` messages that move them. Positions are 0..1 across the surface, origin top left.

use std::collections::BTreeMap;

use super::osc::{Arg, Message};

/// The UDP port TUIO senders use by default.
pub const PORT: u16 = 3333;
/// The most touches tracked at once.
pub const MAX_TOUCHES: usize = 256;

/// One touch: a finger or a tagged object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    pub session: i32,
    pub x: f32,
    pub y: f32,
    /// The object's angle in radians (0 for fingers).
    pub angle: f32,
    /// Is this a tagged object rather than a finger?
    pub object: bool,
}

/// The touches a TUIO stream describes, kept up to date message by message.
#[derive(Clone, Debug, Default)]
pub struct Surface {
    touches: BTreeMap<(bool, i32), Touch>,
    /// The last frame number seen.
    pub frame: i32,
}

fn num(a: Option<&Arg>) -> Option<f32> {
    a.and_then(Arg::number).map(|v| v as f32)
}

fn int(a: Option<&Arg>) -> Option<i32> {
    match a {
        Some(Arg::Int(v)) => Some(*v),
        _ => None,
    }
}

impl Surface {
    /// Applies one message; others than the two profiles are ignored.
    pub fn apply(&mut self, m: &Message) {
        let object = match m.addr.as_str() {
            "/tuio/2Dcur" => false,
            "/tuio/2Dobj" => true,
            _ => return,
        };
        let Some(Arg::Str(cmd)) = m.args.first() else { return };
        let a = &m.args;
        match cmd.as_str() {
            "alive" => {
                let alive: Vec<i32> = a.iter().skip(1).take(MAX_TOUCHES).filter_map(|v| int(Some(v))).collect();
                self.touches.retain(|(o, s), _| *o != object || alive.contains(s));
            }
            "set" => {
                let Some(session) = int(a.get(1)) else { return };
                // 2Dcur: set s x y X Y m; 2Dobj: set s i x y a X Y A m r
                let (x, y, angle) = if object { (num(a.get(3)), num(a.get(4)), num(a.get(5)).unwrap_or(0.0)) } else { (num(a.get(2)), num(a.get(3)), 0.0) };
                let (Some(x), Some(y)) = (x, y) else { return };
                if self.touches.len() >= MAX_TOUCHES && !self.touches.contains_key(&(object, session)) {
                    return;
                }
                let t = Touch { session, x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0), angle: if angle.is_finite() { angle } else { 0.0 }, object };
                self.touches.insert((object, session), t);
            }
            "fseq" => {
                if let Some(f) = int(a.get(1)) {
                    self.frame = f;
                }
            }
            _ => {}
        }
    }

    /// Every touch, fingers first, each kind in session order.
    pub fn touches(&self) -> impl Iterator<Item = &Touch> {
        self.touches.values()
    }

    pub fn len(&self) -> usize {
        self.touches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.touches.is_empty()
    }
}

/// The messages a sender writes for `fingers` (session, x, y) in frame `frame`: source, alive,
/// one set per finger and fseq, as one bundle's contents.
pub fn cursor_frame(fingers: &[(i32, f32, f32)], frame: i32) -> Vec<Message> {
    let mut v = vec![
        Message::new("/tuio/2Dcur", vec![Arg::Str("source".into()), Arg::Str("weavecraft".into())]),
        Message::new("/tuio/2Dcur", std::iter::once(Arg::Str("alive".into())).chain(fingers.iter().map(|f| Arg::Int(f.0))).collect()),
    ];
    for &(s, x, y) in fingers {
        v.push(Message::new(
            "/tuio/2Dcur",
            vec![Arg::Str("set".into()), Arg::Int(s), Arg::Float(x), Arg::Float(y), Arg::Float(0.0), Arg::Float(0.0), Arg::Float(0.0)],
        ));
    }
    v.push(Message::new("/tuio/2Dcur", vec![Arg::Str("fseq".into()), Arg::Int(frame)]));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::osc;

    #[test]
    fn touches_appear_move_and_end() {
        let mut s = Surface::default();
        for m in osc::decode(&osc::encode_bundle(1, &cursor_frame(&[(1, 0.25, 0.5), (2, 0.75, 0.5)], 10))).unwrap() {
            s.apply(&m);
        }
        assert_eq!(s.len(), 2);
        assert_eq!(s.frame, 10);
        for m in cursor_frame(&[(2, 0.8, 0.1)], 11) {
            s.apply(&m);
        }
        let t: Vec<_> = s.touches().copied().collect();
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].session, t[0].x, t[0].y), (2, 0.8, 0.1));
        // an object keeps its angle beside the fingers
        s.apply(&Message::new(
            "/tuio/2Dobj",
            vec![
                Arg::Str("set".into()),
                Arg::Int(5),
                Arg::Int(3),
                Arg::Float(0.5),
                Arg::Float(0.5),
                Arg::Float(1.5),
                Arg::Float(0.0),
                Arg::Float(0.0),
                Arg::Float(0.0),
                Arg::Float(0.0),
                Arg::Float(0.0),
            ],
        ));
        assert!(s.touches().any(|t| t.object && t.angle == 1.5));
    }

    #[test]
    fn hostile_messages_are_ignored_or_bounded() {
        let mut s = Surface::default();
        s.apply(&Message::new("/tuio/2Dcur", vec![Arg::Str("set".into()), Arg::Str("x".into())]));
        s.apply(&Message::new("/tuio/2Dcur", vec![Arg::Str("set".into()), Arg::Int(1), Arg::Float(f32::NAN), Arg::Float(9.0)]));
        assert!(s.is_empty());
        for k in 0..(MAX_TOUCHES as i32 + 50) {
            s.apply(&Message::new("/tuio/2Dcur", vec![Arg::Str("set".into()), Arg::Int(k), Arg::Float(2.0), Arg::Float(-1.0)]));
        }
        assert_eq!(s.len(), MAX_TOUCHES);
        assert!(s.touches().all(|t| (0.0..=1.0).contains(&t.x) && (0.0..=1.0).contains(&t.y)));
    }
}
