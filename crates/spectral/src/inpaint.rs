//! Reconstruction of missing or damaged regions (inpainting).
//!
//! Short gaps (under 50 ms) are bridged by linear prediction from both sides. Longer ones are
//! filled by example: the clip is searched for the passage whose surroundings best match the
//! gap's surroundings (log band energies before and after, so a repeated bar or phrase is
//! found), and that passage is copied in with short crossfades, its level matched to the edges.
//! A learned model replaces the search when one is installed (`audio.inpaint`): it receives the
//! clip and a second channel that is 1 inside the gap and returns the filled clip.

use crate::model::AudioModel;
use crate::{at, clean};

/// Feature frames per second for the search.
const FPS: f64 = 50.0;
const BANDS: usize = 16;

fn features(x: &[f32], sr: u32) -> Vec<[f32; BANDS]> {
    let hop = (f64::from(sr) / FPS) as usize;
    let stft = crate::stft::Stft::new((hop * 2).next_power_of_two(), 2);
    let n = stft.n();
    let (mut re, mut im) = (Vec::new(), Vec::new());
    let edges: Vec<usize> = (0..=BANDS).map(|b| ((60.0 * (12_000.0f64 / 60.0).powf(b as f64 / BANDS as f64)) * n as f64 / f64::from(sr)) as usize).collect();
    (0..x.len() / hop.max(1) + 1)
        .map(|t| {
            stft.frame_at(x, (t * hop) as i64, &mut re, &mut im);
            let mut f = [0.0f32; BANDS];
            for (b, v) in f.iter_mut().enumerate() {
                let (a, e) = (edges.get(b).copied().unwrap_or(0), edges.get(b + 1).copied().unwrap_or(0).max(edges.get(b).copied().unwrap_or(0) + 1));
                *v = ((a..e).map(|k| at(&re, k).powi(2) + at(&im, k).powi(2)).sum::<f32>() + 1e-9).ln();
            }
            f
        })
        .collect()
}

/// Repairs `x` over `gap` (start, end samples).
pub fn inpaint(x: &[f32], sample_rate: u32, gap: (usize, usize), model: Option<&mut dyn AudioModel>, cancel: &dyn Fn() -> bool) -> Result<Vec<f32>, String> {
    let sr = crate::rate(sample_rate);
    let mut y = crate::clip(x, sr);
    let (s, e) = (gap.0.min(y.len()), gap.1.min(y.len()));
    if e <= s {
        return Err("the region is empty".into());
    }
    let len = e - s;
    if let Some(m) = model {
        let mask: Vec<f32> = (0..y.len()).map(|i| if (s..e).contains(&i) { 1.0 } else { 0.0 }).collect();
        let mut holed = y.clone();
        holed.get_mut(s..e).unwrap_or_default().fill(0.0);
        let out = m.run(&[holed, mask], sr, cancel)?;
        let filled = out.into_iter().next().ok_or("the model gave no output")?;
        for i in s..e {
            if let Some(o) = y.get_mut(i) {
                *o = clean(at(&filled, i));
            }
        }
        return Ok(y);
    }
    if (len as f64) < f64::from(sr) * 0.05 {
        return Ok(bridge(&y, s, e));
    }
    let f = features(&y, sr);
    let hop = (f64::from(sr) / FPS) as usize;
    let (gs, ge) = (s / hop.max(1), e.div_ceil(hop.max(1)));
    let gl = ge - gs;
    let ctx = (FPS * 0.5) as usize; // half a second each side
    let score = |c: usize| -> f32 {
        // candidate passage starts at frame c; compare its context with the gap's
        let mut d = 0.0f32;
        let mut count = 0usize;
        for i in 1..=ctx {
            for (a, b) in [(gs.checked_sub(i), c.checked_sub(i)), (Some(ge + i - 1), Some(c + gl + i - 1))] {
                if let (Some(a), Some(b)) = (a, b)
                    && let (Some(fa), Some(fb)) = (f.get(a), f.get(b))
                {
                    d += fa.iter().zip(fb).map(|(p, q)| (p - q).abs()).sum::<f32>();
                    count += 1;
                }
            }
        }
        if count < ctx { f32::INFINITY } else { d / count as f32 }
    };
    let mut best = (f32::INFINITY, None);
    for c in 0..f.len().saturating_sub(gl) {
        if cancel() {
            return Err("cancelled".into());
        }
        // the source must not overlap the gap or its context
        if c + gl + 2 * ctx > gs && c < ge + 2 * ctx {
            continue;
        }
        let v = score(c);
        if v < best.0 {
            best = (v, Some(c));
        }
    }
    let Some(c) = best.1 else { return Ok(bridge(&y, s, e)) };
    let src = c * hop + (s - gs * hop);
    let fade = ((f64::from(sr) * 0.01) as usize).clamp(1, len / 2 + 1);
    // level match to the edges
    let edge = |a: usize, b: usize| crate::rms(y.get(a.min(y.len())..b.min(y.len())).unwrap_or_default());
    let want = 0.5 * (edge(s.saturating_sub(4800), s) + edge(e, e + 4800));
    let have = 0.5 * (edge(src.saturating_sub(4800), src) + edge(src + len, src + len + 4800));
    let g = if have > 1e-6 { (want / have).clamp(0.25, 4.0) } else { 1.0 };
    let orig = y.clone();
    for i in 0..len + 2 * fade {
        let d = (s + i).checked_sub(fade);
        let Some(d) = d else { continue };
        let Some(o) = y.get_mut(d) else { continue };
        let v = at(&orig, (src + i).saturating_sub(fade)) * g;
        let w = if i < 2 * fade {
            i as f32 / (2 * fade) as f32
        } else if i >= len {
            1.0 - (i - len) as f32 / (2 * fade) as f32
        } else {
            1.0
        };
        // inside the gap only the copy; around it, a crossfade from the original
        *o = if (s..e).contains(&d) { clean(v) } else { clean(*o * (1.0 - w) + v * w) };
    }
    Ok(y)
}

/// Fills `s..e` by linear prediction from both sides, crossfaded.
fn bridge(x: &[f32], s: usize, e: usize) -> Vec<f32> {
    let mut y = x.to_vec();
    let len = e - s;
    let ctx = (len * 4).clamp(256, 4096);
    let order = 24;
    let before: Vec<f32> = x.get(s.saturating_sub(ctx)..s).unwrap_or_default().to_vec();
    let after_rev: Vec<f32> = x.get(e..(e + ctx).min(x.len())).unwrap_or_default().iter().rev().copied().collect();
    let predict = |ctx: &[f32]| -> Vec<f32> {
        let mut v = ctx.to_vec();
        let coeffs = crate::assist::ar(ctx, order);
        for _ in 0..len {
            let p: f64 = coeffs.iter().enumerate().map(|(i, c)| c * f64::from(at(&v, v.len().wrapping_sub(1 + i)))).sum();
            v.push(p.clamp(-4.0, 4.0) as f32);
        }
        v.split_off(ctx.len())
    };
    let (f, b) = (predict(&before), predict(&after_rev));
    for i in 0..len {
        let w = (i as f32 + 0.5) / len as f32;
        if let Some(o) = y.get_mut(s + i) {
            *o = clean(at(&f, i) * (1.0 - w) + at(&b, len - 1 - i) * w);
        }
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    /// A one-second pattern repeated four times: a rising arpeggio.
    fn pattern() -> Vec<f32> {
        let mut bar = Vec::new();
        for f in [220.0, 277.0, 330.0, 440.0] {
            bar.extend(tone(|_| f, 0.25, 0.4));
        }
        bar.iter().copied().cycle().take(bar.len() * 4).collect()
    }

    #[test]
    fn a_long_gap_is_filled_from_a_matching_passage() {
        let x = pattern();
        let mut damaged = x.clone();
        let (s, e) = (48_000 * 2 + 6000, 48_000 * 2 + 6000 + 19_200); // 0.4 s
        damaged[s..e].fill(0.0);
        let y = inpaint(&damaged, 48_000, (s, e), None, &|| false).unwrap();
        let c = corr(&y[s..e], &x[s..e]);
        assert!(c > 0.8, "{c}");
        assert_eq!(&y[..s - 1000], &x[..s - 1000]);
    }

    #[test]
    fn a_short_gap_is_bridged() {
        let x = sine(300.0, 0.5, 0.5);
        let mut d = x.clone();
        d[10_000..10_480].fill(0.0);
        let y = inpaint(&d, 48_000, (10_000, 10_480), None, &|| false).unwrap();
        let err: f32 = y[10_000..10_480].iter().zip(&x[10_000..10_480]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.1, "{err}");
    }

    #[test]
    fn a_model_fills_the_gap_when_installed() {
        let x = noise(4800, 0.3, 1);
        let mut m = crate::model::tests::Gains(vec![1.0]);
        let y = inpaint(&x, 48_000, (100, 200), Some(&mut m), &|| false).unwrap();
        assert_eq!(y[150], 0.0); // the stand-in model echoes the holed clip
        assert_eq!(y[50], x[50]);
        assert!(inpaint(&x, 48_000, (300, 300), None, &|| false).is_err());
    }
}
