//! PJLink class 1 projector and display control, from the published specification: one TCP
//! connection per request to port 4352, a greeting that may ask for a password (answered with
//! an MD5 digest of the projector's random number and the password), then one command line such
//! as `%1POWR 1` and its answer `%1POWR=OK`.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// PJLink's TCP port.
pub const PORT: u16 = 4352;
/// The longest line read from a projector.
const MAX_LINE: usize = 256;

/// Why a request failed.
#[derive(Debug, PartialEq, Eq)]
pub enum PjError {
    Io(String),
    /// The projector's answer did not follow the protocol.
    Protocol(String),
    /// The projector wants a password and none was given, or it refused the one given.
    Password,
    /// The command or its parameter is not one the projector knows (ERR1, ERR2).
    Refused,
    /// The projector cannot do it now, for example while warming up (ERR3).
    Busy,
    /// The projector reports a fault (ERR4).
    Fault,
    /// The command or parameter has characters PJLink does not allow.
    BadRequest,
}

impl std::fmt::Display for PjError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PjError::Io(e) => write!(f, "could not talk to the projector: {e}"),
            PjError::Protocol(e) => write!(f, "the projector's answer was not understood: {e}"),
            PjError::Password => write!(f, "the projector needs a password, or refused the one given"),
            PjError::Refused => write!(f, "the projector does not know that command or setting"),
            PjError::Busy => write!(f, "the projector cannot do that now (it may be warming up or cooling down)"),
            PjError::Fault => write!(f, "the projector reports a fault"),
            PjError::BadRequest => write!(f, "a PJLink command is four letters and a short plain-text setting"),
        }
    }
}

fn io(e: std::io::Error) -> PjError {
    PjError::Io(e.to_string())
}

fn read_line(s: &mut TcpStream) -> Result<String, PjError> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = s.read(&mut byte).map_err(io)?;
        if n == 0 || byte[0] == b'\r' {
            break;
        }
        if line.len() >= MAX_LINE {
            return Err(PjError::Protocol("line too long".into()));
        }
        line.push(byte[0]);
    }
    String::from_utf8(line).map_err(|_| PjError::Protocol("not text".into()))
}

/// Sends class 1 command `cmd` (four letters, such as `POWR`, `INPT`, `AVMT`, `NAME`) with
/// `param` (`?` asks) and returns the projector's answer after the `=`.
pub fn request(addr: SocketAddr, password: Option<&str>, cmd: &str, param: &str, timeout: Duration) -> Result<String, PjError> {
    if cmd.len() != 4
        || !cmd.bytes().all(|b| b.is_ascii_alphanumeric())
        || param.is_empty()
        || param.len() > 128
        || !param.bytes().all(|b| (0x20..0x7f).contains(&b))
    {
        return Err(PjError::BadRequest);
    }
    let cmd = cmd.to_ascii_uppercase();
    weavecraft_core::network::allowed("projector control").map_err(PjError::Io)?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(io)?;
    s.set_read_timeout(Some(timeout)).map_err(io)?;
    s.set_write_timeout(Some(timeout)).map_err(io)?;
    let greeting = read_line(&mut s)?;
    let prefix = match greeting.split(' ').collect::<Vec<_>>().as_slice() {
        ["PJLINK", "0"] => String::new(),
        ["PJLINK", "1", random] if random.len() <= 32 => match password {
            Some(p) => hex(&md5(format!("{random}{p}").as_bytes())),
            None => return Err(PjError::Password),
        },
        ["PJLINK", "ERRA"] => return Err(PjError::Password),
        _ => return Err(PjError::Protocol(greeting)),
    };
    s.write_all(format!("{prefix}%1{cmd} {param}\r").as_bytes()).map_err(io)?;
    let answer = read_line(&mut s)?;
    if answer == "PJLINK ERRA" {
        return Err(PjError::Password);
    }
    let value = answer.strip_prefix(&format!("%1{cmd}=")).ok_or_else(|| PjError::Protocol(answer.clone()))?;
    match value {
        "ERR1" | "ERR2" => Err(PjError::Refused),
        "ERR3" => Err(PjError::Busy),
        "ERR4" => Err(PjError::Fault),
        "ERRA" => Err(PjError::Password),
        v => Ok(v.to_string()),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// MD5 (RFC 1321), which PJLink's password exchange uses; not for anything that needs security.
pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((f64::from(i) + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(bits.to_le_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (w, b) in m.iter_mut().zip(chunk.as_chunks::<4>().0) {
            *w = u32::from_le_bytes(*b);
        }
        let [mut a, mut b, mut c, mut d] = h;
        for (i, ki) in k.iter().enumerate() {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let s = S[(i / 16) * 4 + i % 4];
            let t = d;
            d = c;
            c = b;
            b = b.wrapping_add(a.wrapping_add(f).wrapping_add(*ki).wrapping_add(m[g]).rotate_left(s));
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 16];
    for (o, w) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = w.to_le_bytes();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn md5_matches_the_rfc_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(&md5(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890")), "57edf4a22be3c955ac49da2e2107b67a");
    }

    /// A projector on loopback that asks for a password and answers one power command.
    fn projector(answer: &'static str) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            let _ = s.write_all(b"PJLINK 1 498e4a67\r");
            let line = read_line(&mut s).unwrap_or_default();
            let digest = hex(&md5(b"498e4a67JBMIAProjectorLink"));
            let reply = if line == format!("{digest}%1POWR 1") { answer.to_string() } else { "PJLINK ERRA".to_string() };
            let _ = s.write_all(format!("{reply}\r").as_bytes());
        });
        addr
    }

    #[test]
    fn a_password_protected_projector_powers_on() {
        let _l = crate::net_test_lock();
        let t = Duration::from_secs(5);
        assert_eq!(request(projector("%1POWR=OK"), Some("JBMIAProjectorLink"), "POWR", "1", t), Ok("OK".into()));
        assert_eq!(request(projector("%1POWR=OK"), Some("wrong"), "POWR", "1", t), Err(PjError::Password));
        assert_eq!(request(projector("%1POWR=ERR3"), Some("JBMIAProjectorLink"), "POWR", "1", t), Err(PjError::Busy));
        assert_eq!(request(projector("%1POWR=OK"), None, "POWR", "1", t), Err(PjError::Password));
    }

    #[test]
    fn bad_requests_never_reach_the_wire() {
        let a: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let t = Duration::from_millis(10);
        assert_eq!(request(a, None, "POWER", "1", t), Err(PjError::BadRequest));
        assert_eq!(request(a, None, "POWR", "1\r%1POWR 0", t), Err(PjError::BadRequest));
    }
}
