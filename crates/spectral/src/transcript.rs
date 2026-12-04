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

#[cfg(test)]
mod tests {
    use super::*;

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
