//! Swipe typing on the panel's own keyboard: a finger (or the mouse) drawn across the letters, read as a word.
//!
//! The words: a ranked list of common ones (words.txt, most used first), then the system's English dictionary when it
//! is installed (hunspell's en_US, read at run time; unranked). A swipe is matched by shape: each candidate's ideal path
//! (key centre to key centre) against the path drawn, both resampled to the same number of points; the candidate must
//! start and end near where the swipe did, and pass near each of its letters in order. Its score: how far the shapes
//! are apart (in key widths), plus a little for being rarer.

use std::collections::HashMap;
use std::sync::OnceLock;

const RANKED: &str = include_str!("words.txt");
const N: usize = 40;

/// The words, each with its rank (lower is more common)
fn words() -> &'static Vec<(String, u32)> {
    static W: OnceLock<Vec<(String, u32)>> = OnceLock::new();
    W.get_or_init(|| {
        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut out = vec![];
        for (i, w) in RANKED.lines().map(str::trim).filter(|w| !w.is_empty()).enumerate() {
            if seen.insert(w.to_string(), i as u32).is_none() {
                out.push((w.to_string(), i as u32));
            }
        }
        for path in ["/usr/share/hunspell/en_US.dic", "/usr/share/myspell/en_US.dic", "/usr/share/dict/words"] {
            let Ok(t) = std::fs::read_to_string(path) else { continue };
            for l in t.lines() {
                let w = l.split('/').next().unwrap_or("").trim();
                // lower-case words only (names and acronyms are not swiped), plain letters
                if w.len() >= 2 && w.len() <= 18 && w.bytes().all(|b| b.is_ascii_lowercase()) && !seen.contains_key(w) {
                    seen.insert(w.to_string(), 20_000);
                    out.push((w.to_string(), 20_000));
                }
            }
            break;
        }
        out
    })
}

fn resample(pts: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if pts.len() < 2 {
        return vec![pts.first().copied().unwrap_or((0.0, 0.0)); N];
    }
    let seg: Vec<f64> = pts.windows(2).map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt()).collect();
    let total: f64 = seg.iter().sum();
    if total < 1e-6 {
        return vec![pts[0]; N];
    }
    let mut out = Vec::with_capacity(N);
    let (mut i, mut acc) = (0, 0.0);
    for k in 0..N {
        let d = total * k as f64 / (N - 1) as f64;
        while i < seg.len() - 1 && acc + seg[i] < d {
            acc += seg[i];
            i += 1;
        }
        let t = if seg[i] > 0.0 { ((d - acc) / seg[i]).clamp(0.0, 1.0) } else { 0.0 };
        out.push((pts[i].0 + (pts[i + 1].0 - pts[i].0) * t, pts[i].1 + (pts[i + 1].1 - pts[i].1) * t));
    }
    out
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// The words a swipe may have meant, best first (at most `n`). `keys`: each letter's key centre; `kw`: a key's width.
pub fn decode(path: &[(f64, f64)], keys: &[(char, f64, f64)], kw: f64, n: usize) -> Vec<String> {
    if path.len() < 2 || keys.is_empty() || kw <= 0.0 {
        return vec![];
    }
    let at: HashMap<char, (f64, f64)> = keys.iter().map(|(c, x, y)| (*c, (*x, *y))).collect();
    let (p0, p1) = (path[0], *path.last().unwrap());
    let near = |p: (f64, f64)| -> Vec<char> { keys.iter().filter(|(_, x, y)| dist(p, (*x, *y)) <= kw * 1.15).map(|k| k.0).collect() };
    let (starts, ends) = (near(p0), near(p1));
    let drawn = resample(path);
    // the path's length, in keys: a swipe across two keys is not a ten-letter word
    let span: f64 = path.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>() / kw;
    let mut scored: Vec<(f64, &str)> = vec![];
    for (w, rank) in words() {
        let cs: Vec<char> = w.chars().collect();
        if !starts.contains(&cs[0]) || !ends.contains(cs.last().unwrap()) {
            continue;
        }
        let Some(centres) = cs.iter().map(|c| at.get(c).copied()).collect::<Option<Vec<_>>>() else { continue };
        let mut ideal: Vec<(f64, f64)> = vec![];
        for c in centres {
            if ideal.last().is_none_or(|l| dist(*l, c) > 1e-6) {
                ideal.push(c);
            }
        }
        let ilen: f64 = ideal.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>() / kw;
        if (ilen - span).abs() > 2.5 + 0.35 * ilen.max(span) {
            continue;
        }
        // its letters passed near, in order
        let mut j = 0;
        let mut ok = true;
        for c in &ideal {
            match drawn[j..].iter().position(|p| dist(*p, *c) <= kw * 0.95) {
                Some(k) => j += k,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let shape = if ideal.len() < 2 {
            drawn.iter().map(|p| dist(*p, ideal[0])).sum::<f64>() / N as f64 / kw
        } else {
            resample(&ideal).iter().zip(&drawn).map(|(a, b)| dist(*a, *b)).sum::<f64>() / N as f64 / kw
        };
        scored.push((shape + 0.11 * (1.0 + *rank as f64).ln(), w.as_str()));
    }
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.into_iter().take(n).map(|(_, w)| w.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QWERTY layout like the panel's: rows offset as on the keyboard, keys 50 wide
    fn layout() -> Vec<(char, f64, f64)> {
        let rows = [("qwertyuiop", 0.0), ("asdfghjkl", 25.0), ("zxcvbnm", 60.0)];
        let mut out = vec![];
        for (r, (letters, off)) in rows.iter().enumerate() {
            for (i, c) in letters.chars().enumerate() {
                out.push((c, off + 25.0 + i as f64 * 52.0, 23.0 + r as f64 * 52.0));
            }
        }
        out
    }

    /// The path a finger would draw for a word: through its keys, a little off centre, with points along the way
    fn swipe(word: &str, keys: &[(char, f64, f64)], wobble: f64) -> Vec<(f64, f64)> {
        let at: HashMap<char, (f64, f64)> = keys.iter().map(|(c, x, y)| (*c, (*x, *y))).collect();
        let pts: Vec<(f64, f64)> = word.chars().enumerate().map(|(i, c)| {
            let (x, y) = at[&c];
            (x + wobble * ((i as f64 * 1.7).sin()), y + wobble * ((i as f64 * 2.3).cos()))
        }).collect();
        let mut out = vec![];
        for w in pts.windows(2) {
            for k in 0..6 {
                let t = k as f64 / 6.0;
                out.push((w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t));
            }
        }
        out.push(*pts.last().unwrap());
        out
    }

    #[test]
    fn common_words_come_first() {
        let keys = layout();
        for w in ["the", "hello", "change", "chart", "weather", "please", "bigger", "show", "graph", "thanks", "make", "rain", "forecast", "temperature", "wednesday", "wind", "toggle", "layer"] {
            let got = decode(&swipe(w, &keys, 9.0), &keys, 50.0, 4);
            assert_eq!(got.first().map(String::as_str), Some(w), "{w}: {got:?}");
        }
    }

    #[test]
    fn a_short_stroke_is_nothing_long() {
        let keys = layout();
        let got = decode(&[(25.0, 23.0), (30.0, 25.0)], &keys, 50.0, 3);
        assert!(got.iter().all(|w| w.len() <= 3), "{got:?}");
    }
}
