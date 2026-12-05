//! A speech transcript on the timeline: words with their times, search by words, and the audio
//! selection a search hit or a run of words stands for. The words come from a speech model
//! ([`crate::model::SpeechModel`]) on the shared runtime; this module is everything around it,
//! so the editor, scripts and agents can search and select audio by what is said.

use serde::{Deserialize, Serialize};

use crate::model::{SpeechModel, Word};

/// The most words one transcript holds.
pub const MAX_WORDS: usize = 500_000;

/// A clip's words in time order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub words: Vec<Word>,
}

/// Lower case with punctuation removed, for matching.
fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric() || *c == '\'').flat_map(char::to_lowercase).collect()
}

impl Transcript {
    /// A transcript from model output: sanitised, sorted and capped.
    pub fn new(words: Vec<Word>) -> Transcript {
        let mut words: Vec<Word> = words
            .into_iter()
            .take(MAX_WORDS)
            .filter(|w| w.start.is_finite() && w.end.is_finite() && w.end >= w.start && w.start >= 0.0)
            .map(|w| Word {
                text: w.text.chars().filter(|c| !c.is_control()).take(256).collect(),
                confidence: if w.confidence.is_finite() { w.confidence.clamp(0.0, 1.0) } else { 0.0 },
                ..w
            })
            .filter(|w| !w.text.trim().is_empty())
            .collect();
        words.sort_by(|a, b| a.start.total_cmp(&b.start));
        Transcript { words }
    }

    /// A transcript from a timed text file: SubRip subtitles (`.srt`) or label lines
    /// (`start<TAB>end<TAB>text`, seconds), whichever the text is. A cue of several words shares
    /// its time among them by their length. The error names the first line that is neither.
    pub fn from_timed_text(text: &str) -> Result<Transcript, String> {
        let mut words = Vec::new();
        let push_cue = |words: &mut Vec<Word>, start: f64, end: f64, line: &str| {
            let parts: Vec<&str> = line.split_whitespace().take(MAX_WORDS).collect();
            let total: usize = parts.iter().map(|p| p.chars().count().max(1)).sum();
            let mut at = start;
            for p in parts {
                let d = (end - start) * p.chars().count().max(1) as f64 / total.max(1) as f64;
                words.push(Word { text: p.into(), start: at, end: at + d, confidence: 1.0 });
                at += d;
            }
        };
        let lines: Vec<&str> = text.lines().map(|l| l.trim_start_matches('\u{feff}').trim()).collect();
        let mut i = 0;
        while i < lines.len() && words.len() < MAX_WORDS {
            let line = lines.get(i).copied().unwrap_or_default();
            if line.is_empty() || (line.chars().all(|c| c.is_ascii_digit()) && lines.get(i + 1).is_some_and(|l| l.contains("-->"))) {
                i += 1;
                continue;
            }
            if let Some((a, b)) = line.split_once("-->") {
                let (start, end) = (srt_time(a).ok_or(format!("line {}: not a time", i + 1))?, srt_time(b).ok_or(format!("line {}: not a time", i + 1))?);
                let mut cue = Vec::new();
                i += 1;
                while let Some(l) = lines.get(i).filter(|l| !l.is_empty()) {
                    cue.push(*l);
                    i += 1;
                }
                if end >= start {
                    push_cue(&mut words, start, end, &cue.join(" "));
                }
                continue;
            }
            let cols: Vec<&str> = line.splitn(3, '\t').collect();
            match (cols.first().and_then(|s| s.trim().parse::<f64>().ok()), cols.get(1).and_then(|s| s.trim().parse::<f64>().ok()), cols.get(2)) {
                (Some(s), Some(e), Some(t)) if s.is_finite() && e.is_finite() && e >= s => push_cue(&mut words, s, e, t),
                _ => return Err(format!("line {}: neither a subtitle time nor `start<TAB>end<TAB>text`", i + 1)),
            }
            i += 1;
        }
        Ok(Transcript::new(words))
    }

    /// Transcribes `x` with `model`.
    pub fn transcribe(x: &[f32], sample_rate: u32, model: &mut dyn SpeechModel, cancel: &dyn Fn() -> bool) -> Result<Transcript, String> {
        let sr = crate::rate(sample_rate);
        Ok(Transcript::new(model.transcribe(&crate::clip(x, sr), sr, cancel)?))
    }

    /// Every place the phrase `query` is said: (first word, last word) indices. Matching ignores
    /// case and punctuation; an empty query finds nothing.
    pub fn search(&self, query: &str) -> Vec<(usize, usize)> {
        let q: Vec<String> = query.split_whitespace().map(norm).filter(|w| !w.is_empty()).take(64).collect();
        if q.is_empty() {
            return Vec::new();
        }
        let w: Vec<String> = self.words.iter().map(|w| norm(&w.text)).collect();
        (0..w.len().saturating_sub(q.len() - 1))
            .filter(|i| q.iter().enumerate().all(|(j, t)| w.get(i + j).is_some_and(|x| x == t || (j + 1 == q.len() && x.starts_with(t.as_str())))))
            .map(|i| (i, i + q.len() - 1))
            .collect()
    }

    /// The time span of words `first..=last`, seconds.
    pub fn span(&self, first: usize, last: usize) -> Option<(f64, f64)> {
        let (a, b) = (self.words.get(first)?, self.words.get(last.max(first))?);
        Some((a.start, b.end.max(a.start)))
    }

    /// The words that overlap `start..end` seconds, as text.
    pub fn text_in(&self, start: f64, end: f64) -> String {
        self.words.iter().filter(|w| w.end > start && w.start < end).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    /// The word at `secs`.
    pub fn word_at(&self, secs: f64) -> Option<usize> {
        self.words.iter().position(|w| w.start <= secs && secs < w.end)
    }

    /// SubRip subtitles, one cue per line of up to `per_line` words.
    pub fn to_srt(&self, per_line: usize) -> String {
        let per = per_line.clamp(1, 64);
        let stamp = |s: f64| {
            let ms = (s.max(0.0) * 1000.0).round() as u64;
            format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
        };
        let mut out = String::new();
        for (i, chunk) in self.words.chunks(per).enumerate() {
            if let (Some(a), Some(b)) = (chunk.first(), chunk.last()) {
                out.push_str(&format!(
                    "{}\n{} --> {}\n{}\n\n",
                    i + 1,
                    stamp(a.start),
                    stamp(b.end),
                    chunk.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
                ));
            }
        }
        out
    }
}

/// `HH:MM:SS,mmm` (or with a dot) in seconds.
fn srt_time(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut parts = s.split(':');
    let (h, m, sec) = (parts.next()?.trim().parse::<f64>().ok()?, parts.next()?.trim().parse::<f64>().ok()?, parts.next()?.trim().parse::<f64>().ok()?);
    let t = h * 3600.0 + m * 60.0 + sec;
    (parts.next().is_none() && t.is_finite() && t >= 0.0 && h >= 0.0 && m >= 0.0 && sec >= 0.0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_and_label_lines_import_and_are_searched_by_their_words() {
        let srt = "\u{feff}1\n00:00:01,000 --> 00:00:02,000\nopen the door\n\n2\n00:00:03,500 --> 00:00:04,000\nnow\n";
        let t = Transcript::from_timed_text(srt).unwrap();
        assert_eq!(t.words.len(), 4);
        let hit = t.search("the door");
        assert_eq!(hit.len(), 1);
        let (a, b) = t.span(hit[0].0, hit[0].1).unwrap();
        assert!(a > 1.0 && a < 1.5 && (b - 2.0).abs() < 1e-9, "{a} {b}");
        let labels = Transcript::from_timed_text("0.5\t0.9\thello\n1.0\t1.4\tworld\n").unwrap();
        assert_eq!(labels.span(1, 1), Some((1.0, 1.4)));
        // what we write reads back with the same words
        assert_eq!(Transcript::from_timed_text(&t.to_srt(2)).unwrap().words.len(), 4);
        assert!(Transcript::from_timed_text("hello there").unwrap_err().starts_with("line 1"));
        assert!(Transcript::from_timed_text("00:00:0x --> 1\nx\n").is_err());
        assert!(Transcript::from_timed_text("").unwrap().words.is_empty());
    }

    fn w(t: &str, s: f64) -> Word {
        Word { text: t.into(), start: s, end: s + 0.3, confidence: 0.9 }
    }

    fn sample() -> Transcript {
        Transcript::new(vec![w("Take", 1.0), w("the", 1.3), w("left", 1.6), w("turn,", 1.9), w("then", 2.5), w("take", 2.8), w("the", 3.1), w("LEFT", 3.4)])
    }

    #[test]
    fn phrases_are_found_and_selected() {
        let t = sample();
        assert_eq!(t.search("take the left"), [(0, 2), (5, 7)]);
        assert_eq!(t.search("turn"), [(3, 3)]);
        assert_eq!(t.search("tu"), [(3, 3)]);
        assert!(t.search("  ").is_empty());
        let (a, b) = t.span(0, 2).unwrap();
        assert!((a - 1.0).abs() < 1e-9 && (b - 1.9).abs() < 1e-9);
        assert_eq!(t.text_in(2.4, 3.0), "then take");
        assert_eq!(t.word_at(1.95), Some(3));
    }

    #[test]
    fn hostile_words_are_dropped_and_srt_is_written() {
        let t = Transcript::new(vec![
            w("ok", 0.0),
            Word { text: "bad".into(), start: f64::NAN, end: 1.0, confidence: 1.0 },
            Word { text: "\u{7}".into(), start: 1.0, end: 2.0, confidence: f32::NAN },
        ]);
        assert_eq!(t.words.len(), 1);
        let srt = sample().to_srt(4);
        assert!(srt.starts_with("1\n00:00:01,000 --> 00:00:02,200\nTake the left turn,"));
    }
}
