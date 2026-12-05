//! OSC 1.0 (Open Sound Control): messages, bundles and address patterns, from the published
//! specification. Strings are null-terminated and padded to four bytes; numbers are big-endian.

/// The largest packet read or written (the largest UDP payload over IPv4).
pub const MAX_PACKET: usize = 65_507;
/// The most arguments one message may carry.
pub const MAX_ARGS: usize = 256;
/// The most messages one packet may hold, across its bundles.
pub const MAX_MESSAGES: usize = 1024;
/// The deepest bundle nesting read.
pub const MAX_DEPTH: usize = 8;

/// One OSC argument.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Int(i32),
    Float(f32),
    Str(String),
    Blob(Vec<u8>),
    True,
    False,
    Nil,
    Long(i64),
    Double(f64),
}

impl Arg {
    /// The argument as a number, when it is one (true is 1, false 0).
    pub fn number(&self) -> Option<f64> {
        let v = match self {
            Arg::Int(v) => f64::from(*v),
            Arg::Float(v) => f64::from(*v),
            Arg::Long(v) => *v as f64,
            Arg::Double(v) => *v,
            Arg::True => 1.0,
            Arg::False => 0.0,
            _ => return None,
        };
        v.is_finite().then_some(v)
    }

    fn tag(&self) -> u8 {
        match self {
            Arg::Int(_) => b'i',
            Arg::Float(_) => b'f',
            Arg::Str(_) => b's',
            Arg::Blob(_) => b'b',
            Arg::True => b'T',
            Arg::False => b'F',
            Arg::Nil => b'N',
            Arg::Long(_) => b'h',
            Arg::Double(_) => b'd',
        }
    }
}

/// One OSC message: an address and its arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub addr: String,
    pub args: Vec<Arg>,
}

impl Message {
    pub fn new(addr: &str, args: Vec<Arg>) -> Message {
        Message { addr: addr.to_string(), args }
    }

    /// The first argument that is a number.
    pub fn first_number(&self) -> Option<f64> {
        self.args.iter().find_map(Arg::number)
    }
}

/// Why a packet could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OscError {
    TooLong,
    Truncated,
    BadString,
    NoTypeTags,
    UnknownType(u8),
    TooMany,
    TooDeep,
    BadAddress,
}

impl std::fmt::Display for OscError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OscError::TooLong => write!(f, "OSC packet longer than {MAX_PACKET} bytes"),
            OscError::Truncated => write!(f, "OSC packet cut short"),
            OscError::BadString => write!(f, "OSC string is not terminated text"),
            OscError::NoTypeTags => write!(f, "OSC message has no type tags"),
            OscError::UnknownType(t) => write!(f, "OSC type tag `{}` is not supported", char::from(*t)),
            OscError::TooMany => write!(f, "OSC packet holds too many messages or arguments"),
            OscError::TooDeep => write!(f, "OSC bundles nested too deeply"),
            OscError::BadAddress => write!(f, "OSC address does not start with `/`"),
        }
    }
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend(s.bytes().filter(|b| *b != 0));
    out.push(0);
    pad(out);
}

/// The message as an OSC packet.
pub fn encode(m: &Message) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + m.addr.len());
    put_str(&mut out, &m.addr);
    let tags: String = std::iter::once(',').chain(m.args.iter().map(|a| char::from(a.tag()))).collect();
    put_str(&mut out, &tags);
    for a in &m.args {
        match a {
            Arg::Int(v) => out.extend(v.to_be_bytes()),
            Arg::Float(v) => out.extend(v.to_be_bytes()),
            Arg::Long(v) => out.extend(v.to_be_bytes()),
            Arg::Double(v) => out.extend(v.to_be_bytes()),
            Arg::Str(s) => put_str(&mut out, s),
            Arg::Blob(b) => {
                let n = b.len().min(i32::MAX as usize);
                out.extend((n as i32).to_be_bytes());
                out.extend(b.iter().take(n));
                pad(&mut out);
            }
            Arg::True | Arg::False | Arg::Nil => {}
        }
    }
    out
}

/// Messages in one bundle with time tag `time` (NTP format; 1 means "now").
pub fn encode_bundle(time: u64, msgs: &[Message]) -> Vec<u8> {
    let mut out = Vec::new();
    put_str(&mut out, "#bundle");
    out.extend(time.to_be_bytes());
    for m in msgs {
        let e = encode(m);
        out.extend((e.len() as i32).to_be_bytes());
        out.extend(e);
    }
    out
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], OscError> {
        let end = self.at.checked_add(n).ok_or(OscError::Truncated)?;
        let s = self.b.get(self.at..end).ok_or(OscError::Truncated)?;
        self.at = end;
        Ok(s)
    }

    fn four(&mut self) -> Result<[u8; 4], OscError> {
        let s = self.take(4)?;
        Ok([s[0], s[1], s[2], s[3]])
    }

    fn eight(&mut self) -> Result<[u8; 8], OscError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(a)
    }

    fn string(&mut self) -> Result<String, OscError> {
        let rest = self.b.get(self.at..).ok_or(OscError::Truncated)?;
        let len = rest.iter().position(|c| *c == 0).ok_or(OscError::BadString)?;
        let text = std::str::from_utf8(&rest[..len]).map_err(|_| OscError::BadString)?.to_string();
        // the string, its terminator and padding to four bytes
        self.take((len + 4) & !3)?;
        Ok(text)
    }
}

/// Every message in a packet, bundles flattened in order.
pub fn decode(bytes: &[u8]) -> Result<Vec<Message>, OscError> {
    if bytes.len() > MAX_PACKET {
        return Err(OscError::TooLong);
    }
    let mut out = Vec::new();
    decode_into(bytes, 0, &mut out)?;
    Ok(out)
}

fn decode_into(bytes: &[u8], depth: usize, out: &mut Vec<Message>) -> Result<(), OscError> {
    if depth > MAX_DEPTH {
        return Err(OscError::TooDeep);
    }
    if bytes.starts_with(b"#bundle\0") {
        let mut r = Reader { b: bytes, at: 8 };
        r.eight()?; // time tag: messages are applied on arrival
        while r.at < bytes.len() {
            let n = i32::from_be_bytes(r.four()?);
            let n = usize::try_from(n).map_err(|_| OscError::Truncated)?;
            let part = r.take(n)?;
            decode_into(part, depth + 1, out)?;
        }
        return Ok(());
    }
    if out.len() >= MAX_MESSAGES {
        return Err(OscError::TooMany);
    }
    out.push(decode_message(bytes)?);
    Ok(())
}

fn decode_message(bytes: &[u8]) -> Result<Message, OscError> {
    let mut r = Reader { b: bytes, at: 0 };
    let addr = r.string()?;
    if !addr.starts_with('/') {
        return Err(OscError::BadAddress);
    }
    if r.at >= bytes.len() {
        // OSC 1.0 allows old senders that leave the type tags out; such a message has no arguments
        return Ok(Message { addr, args: Vec::new() });
    }
    let tags = r.string()?;
    let tags = tags.strip_prefix(',').ok_or(OscError::NoTypeTags)?;
    if tags.len() > MAX_ARGS {
        return Err(OscError::TooMany);
    }
    let mut args = Vec::with_capacity(tags.len());
    for t in tags.bytes() {
        args.push(match t {
            b'i' => Arg::Int(i32::from_be_bytes(r.four()?)),
            b'f' => Arg::Float(f32::from_be_bytes(r.four()?)),
            b'h' => Arg::Long(i64::from_be_bytes(r.eight()?)),
            b'd' => Arg::Double(f64::from_be_bytes(r.eight()?)),
            b's' | b'S' => Arg::Str(r.string()?),
            b'b' => {
                let n = usize::try_from(i32::from_be_bytes(r.four()?)).map_err(|_| OscError::Truncated)?;
                let blob = r.take(n)?.to_vec();
                r.take((4 - n % 4) % 4)?;
                Arg::Blob(blob)
            }
            b'T' => Arg::True,
            b'F' => Arg::False,
            b'N' | b'I' => Arg::Nil,
            other => return Err(OscError::UnknownType(other)),
        });
    }
    Ok(Message { addr, args })
}

/// Does `addr` match the OSC address `pattern`? Supports `*` (any run within one part), `?` (one
/// character), `[abc]` / `[a-z]` / `[!a]` and `{one,two}`, part by part as OSC 1.0 describes.
pub fn matches(pattern: &str, addr: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').collect();
    let a: Vec<&str> = addr.split('/').collect();
    p.len() == a.len() && p.iter().zip(&a).all(|(p, a)| part(p.as_bytes(), a.as_bytes(), 0))
}

fn part(p: &[u8], a: &[u8], depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    let Some((&c, rest)) = p.split_first() else { return a.is_empty() };
    match c {
        b'*' => (0..=a.len()).any(|k| part(rest, &a[k..], depth + 1)),
        b'?' => !a.is_empty() && part(rest, &a[1..], depth + 1),
        b'[' => {
            let Some(end) = rest.iter().position(|x| *x == b']') else { return false };
            let (set, after) = (&rest[..end], &rest[end + 1..]);
            let Some((&ch, tail)) = a.split_first() else { return false };
            let (neg, set) = match set.split_first() {
                Some((b'!', s)) => (true, s),
                _ => (false, set),
            };
            let mut hit = false;
            let mut k = 0;
            while k < set.len() {
                if k + 2 < set.len() && set[k + 1] == b'-' {
                    hit |= set[k] <= ch && ch <= set[k + 2];
                    k += 3;
                } else {
                    hit |= set[k] == ch;
                    k += 1;
                }
            }
            hit != neg && part(after, tail, depth + 1)
        }
        b'{' => {
            let Some(end) = rest.iter().position(|x| *x == b'}') else { return false };
            let after = &rest[end + 1..];
            rest[..end].split(|x| *x == b',').any(|alt| a.starts_with(alt) && part(after, &a[alt.len()..], depth + 1))
        }
        _ => a.first() == Some(&c) && part(rest, &a[1..], depth + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_bundles_round_trip() {
        let m = Message::new(
            "/weave/a",
            vec![Arg::Int(-3), Arg::Float(0.5), Arg::Str("hi".into()), Arg::Blob(vec![1, 2, 3]), Arg::True, Arg::Long(7), Arg::Double(2.5), Arg::Nil],
        );
        let bytes = encode(&m);
        assert!(bytes.len().is_multiple_of(4));
        assert_eq!(decode(&bytes).unwrap(), vec![m.clone()]);
        let b = encode_bundle(1, &[m.clone(), Message::new("/x", vec![])]);
        let back = decode(&b).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], m);
    }

    #[test]
    fn the_specification_example_decodes() {
        // OSC 1.0's own example: "/oscillator/4/frequency" with the float 440.0
        let mut b = b"/oscillator/4/frequency\0,f\0\0".to_vec();
        b.extend([0x43, 0xdc, 0x00, 0x00]);
        let m = decode(&b).unwrap();
        assert_eq!(m[0].addr, "/oscillator/4/frequency");
        assert_eq!(m[0].first_number(), Some(440.0));
    }

    #[test]
    fn hostile_packets_are_errors() {
        assert!(decode(&[]).is_err());
        assert!(decode(b"/a\0\0,i\0\0\0").is_err());
        assert!(decode(b"noslash\0,\0\0\0").is_err());
        assert!(decode(&vec![0u8; MAX_PACKET + 1]).is_err());
        // a bundle claiming a part longer than itself
        let mut b = b"#bundle\0".to_vec();
        b.extend([0u8; 8]);
        b.extend(1000i32.to_be_bytes());
        assert!(decode(&b).is_err());
        // bundles nested past the limit
        let mut inner = encode(&Message::new("/x", vec![]));
        for _ in 0..(MAX_DEPTH + 2) {
            let mut b = b"#bundle\0".to_vec();
            b.extend([0u8; 8]);
            b.extend((inner.len() as i32).to_be_bytes());
            b.extend(&inner);
            inner = b;
        }
        assert_eq!(decode(&inner), Err(OscError::TooDeep));
        let mut seed = 0x1234_5678u64;
        for _ in 0..2000 {
            let n = (seed % 64) as usize;
            let bytes: Vec<u8> = (0..n)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    (seed & 0xff) as u8
                })
                .collect();
            let _ = decode(&bytes);
        }
    }

    #[test]
    fn address_patterns_match_part_by_part() {
        assert!(matches("/layer/*/opacity", "/layer/2/opacity"));
        assert!(!matches("/layer/*/opacity", "/layer/2/3/opacity"));
        assert!(matches("/a/?", "/a/b") && !matches("/a/?", "/a/bc"));
        assert!(matches("/ch/[1-3]", "/ch/2") && !matches("/ch/[!1-3]", "/ch/2"));
        assert!(matches("/{red,green}/level", "/green/level") && !matches("/{red,green}/level", "/blue/level"));
    }
}
