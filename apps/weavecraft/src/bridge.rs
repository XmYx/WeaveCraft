//! The external-editor round trip: a host (a DAW, a video editor, a script) opens a file at a
//! position in WeaveCraft's Spectral workspace, the user edits it, and WeaveCraft writes the
//! result back and tells the host over a socket.
//!
//! From the command line: `weavecraft --edit take.wav --at 12.5 --notify 127.0.0.1:7777`. The
//! host listens on the loopback address and reads one JSON line per event:
//! `{"event":"opened","file":"..."}` when the file is up, and
//! `{"event":"saved","file":"...","result":"...","seconds":3.2}` when the user sends the result
//! back. The result goes to `--result PATH`, or beside the file as `<name>.weavecraft.wav`; the
//! host's own file is never overwritten.

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The largest file read, in bytes.
const MAX_FILE: u64 = 1 << 30;
/// How long a host gets to accept a notification.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);

/// What the host asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub file: PathBuf,
    /// Where to open it, in seconds.
    pub at: f64,
    /// The host's loopback address, for events.
    pub notify: Option<String>,
    /// Where the result goes; beside the file when not given.
    pub result: Option<PathBuf>,
}

impl Request {
    /// Where the result is written.
    pub fn result_path(&self) -> PathBuf {
        self.result.clone().unwrap_or_else(|| {
            let stem = self.file.file_stem().map_or_else(|| "result".to_string(), |s| s.to_string_lossy().into_owned());
            self.file.with_file_name(format!("{stem}.weavecraft.wav"))
        })
    }
}

/// A file read as mono: the channels averaged.
pub struct Loaded {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// Reads any audio file the suite's decoders know, at most `max_seconds` of it, as mono.
pub fn load(path: &Path, max_seconds: f64) -> Result<Loaded, String> {
    let len = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if len > MAX_FILE {
        return Err(format!("{}: the file is larger than {} MB", path.display(), MAX_FILE >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    let (_, buf) = craft_audio::decode(&bytes, ext.as_deref()).map_err(|e| format!("{}: {e}", path.display()))?;
    let n = buf.channels.iter().map(Vec::len).min().unwrap_or(0);
    let n = n.min((max_seconds.max(0.0) * f64::from(buf.sample_rate)) as usize);
    let k = buf.channels.len().max(1) as f32;
    let samples =
        (0..n).map(|i| buf.channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / k).map(|s| if s.is_finite() { s } else { 0.0 }).collect();
    Ok(Loaded { samples, sample_rate: buf.sample_rate })
}

/// Writes mono `samples` as a 32-bit float WAV.
pub fn save(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    let bytes = craft_audio::pcm_export::write_wav(samples, 1, sample_rate, craft_audio::pcm_export::SampleFormat::Float32)?;
    craft_atomic::atomic_write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Sends one line to the host. Only a loopback address is accepted, so a command line cannot make
/// WeaveCraft talk to another machine.
pub fn notify(addr: &str, line: &str) -> Result<(), String> {
    let a: SocketAddr = addr.parse().map_err(|_| format!("{addr} is not an address like 127.0.0.1:7777"))?;
    if !a.ip().is_loopback() {
        return Err(format!("{addr} is not a loopback address"));
    }
    weavecraft_core::network::allowed("telling the host editor")?;
    let mut s = TcpStream::connect_timeout(&a, NOTIFY_TIMEOUT).map_err(|e| format!("{addr}: {e}"))?;
    s.set_write_timeout(Some(NOTIFY_TIMEOUT)).map_err(|e| e.to_string())?;
    s.write_all(line.as_bytes()).and_then(|()| s.write_all(b"\n")).map_err(|e| format!("{addr}: {e}"))
}

/// The line for an event about `file`.
pub fn event(name: &str, file: &Path, extra: serde_json::Value) -> String {
    let mut v = serde_json::json!({ "event": name, "file": file.display().to_string() });
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        o.extend(e.iter().map(|(k, x)| (k.clone(), x.clone())));
    }
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-bridge-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn a_saved_wav_loads_back_the_same_and_stereo_is_mixed_to_mono() {
        let dir = temp("wav");
        let x: Vec<f32> = (0..4800).map(|k| 0.5 * (k as f32 * 0.05).sin()).collect();
        save(&dir.join("a.wav"), &x, 44_100).unwrap();
        let l = load(&dir.join("a.wav"), 10.0).unwrap();
        assert_eq!(l.sample_rate, 44_100);
        assert_eq!(l.samples.len(), 4800);
        assert!(l.samples.iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-6));
        let stereo: Vec<f32> = x.iter().flat_map(|s| [*s, 0.0]).collect();
        let bytes = craft_audio::pcm_export::write_wav(&stereo, 2, 48_000, craft_audio::pcm_export::SampleFormat::Float32).unwrap();
        std::fs::write(dir.join("s.wav"), bytes).unwrap();
        let m = load(&dir.join("s.wav"), 10.0).unwrap();
        assert!(m.samples.iter().zip(&x).all(|(a, b)| (a - b * 0.5).abs() < 1e-6), "the channels are averaged");
        assert_eq!(load(&dir.join("s.wav"), 0.05).unwrap().samples.len(), 2400, "held to the longest allowed");
        assert!(load(&dir.join("missing.wav"), 1.0).is_err());
        std::fs::write(dir.join("junk.wav"), b"not audio at all").unwrap();
        assert!(load(&dir.join("junk.wav"), 1.0).is_err(), "a broken file is an error, not a crash");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_result_goes_beside_the_file_unless_told_otherwise() {
        let r = Request { file: PathBuf::from("/a/b/take.wav"), ..Request::default() };
        assert_eq!(r.result_path(), PathBuf::from("/a/b/take.weavecraft.wav"));
        let r = Request { result: Some(PathBuf::from("/x/y.wav")), ..r };
        assert_eq!(r.result_path(), PathBuf::from("/x/y.wav"));
    }

    #[test]
    fn a_host_listening_on_loopback_hears_the_events_and_nothing_else_is_reachable() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            line
        });
        notify(&addr, &event("saved", Path::new("/a/take.wav"), serde_json::json!({"seconds": 3.5}))).unwrap();
        let got: serde_json::Value = serde_json::from_str(t.join().unwrap().trim()).unwrap();
        assert_eq!(got["event"], "saved");
        assert_eq!(got["file"], "/a/take.wav");
        assert_eq!(got["seconds"], 3.5);
        assert!(notify("8.8.8.8:53", "x").unwrap_err().contains("loopback"));
        assert!(notify("example.com:80", "x").is_err());
        assert!(notify("127.0.0.1:1", "x").is_err(), "nobody listening is an error the user sees");
    }
}
