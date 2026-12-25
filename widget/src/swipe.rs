//! Swipe typing on the panel's own keyboard: a finger (or the mouse) drawn across the letters, read as a word.
//!
//! The words: a ranked list of common ones (words.txt, most used first), then English's every word form (the en_US
//! Hunspell dictionary with its affixes applied, words-en.txt.gz: built in, so a phone has them too; unranked, the
//! stems before the forms made from them), and the person's own words - what they have sent (`learn`), ranked by how
//! often, ones the dictionary lacks included. A swipe is matched by shape: each candidate's ideal path
//! (key centre to key centre) against the path drawn, both resampled to the same number of points; the candidate must
//! start and end near where the swipe did, and pass near each of its letters in order. Its score: how far the shapes
//! are apart (in key widths), plus a little for being rarer.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};

const RANKED: &str = include_str!("words.txt");
/// (its notice: words-en.LICENSE.txt)
const ENGLISH: &[u8] = include_bytes!("words-en.txt.gz");

/// The person's words: how often each was sent
static MINE: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

/// Words sent, learnt (each message's text)
pub fn learn<'a>(texts: impl IntoIterator<Item = &'a str>) {
    let mut g = MINE.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    for t in texts {
        // (not code, links or addresses: words)
        for w in t.split(|c: char| !c.is_alphabetic() && c != '\'' && c != '`' && c != '/' && c != '.' && c != '_' && c != '@') {
            let w = w.trim_matches(|c: char| c == '\'' || c == '.');
            if w.len() >= 2 && w.len() <= 18 && w.bytes().all(|b| b.is_ascii_alphabetic()) {
                *m.entry(w.to_ascii_lowercase()).or_insert(0) += 1;
            }
        }
    }
}

/// A word's rank as the person uses it (lower is more theirs), if they do
fn mine(m: &HashMap<String, u32>, w: &str) -> Option<u32> {
    m.get(w).map(|&n| 240 / n.min(240))
}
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
        let mut text = String::new();
        let _ = flate2::read::GzDecoder::new(ENGLISH).read_to_string(&mut text);
        let mut rank = 20_000;
        for w in text.lines() {
            // (the stems, then '#', then the forms made from them: a little rarer)
            if w == "#" {
                rank = 30_000;
            } else if !seen.contains_key(w) {
                seen.insert(w.to_string(), rank);
                out.push((w.to_string(), rank));
            }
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
    let mut scored: Vec<(f64, String)> = vec![];
    let my = MINE.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    // the dictionary's words (the person's rank where theirs is better), then theirs it lacks (sent more than once)
    static KNOWN: OnceLock<std::collections::HashSet<&'static str>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| words().iter().map(|(w, _)| w.as_str()).collect());
    let theirs: Vec<(String, u32)> = my.iter().filter(|(w, n)| **n >= 2 && !known.contains(w.as_str())).map(|(w, _)| (w.clone(), mine(&my, w).unwrap_or(240))).collect();
    for (w, rank) in words().iter().map(|(w, r)| (w, mine(&my, w).map_or(*r, |m| m.min(*r)))).chain(theirs.iter().map(|(w, r)| (w, *r))) {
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
        scored.push((shape + 0.11 * (1.0 + rank as f64).ln(), w.clone()));
    }
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.into_iter().take(n).map(|(_, w)| w).collect()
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
    fn word_forms_are_known_and_the_persons_words_learnt() {
        let keys = layout();
        for w in ["walking", "changed", "messages", "panels", "rendering"] {
            let got = decode(&swipe(w, &keys, 6.0), &keys, 50.0, 5);
            assert!(got.iter().any(|g| g == w), "{w}: {got:?}");
        }
        // a word of theirs no dictionary has: swiped once they have sent it twice
        assert!(!decode(&swipe("lcars", &keys, 6.0), &keys, 50.0, 5).iter().any(|g| g == "lcars"));
        learn(["the LCARS panel", "an lcars program"]);
        let got = decode(&swipe("lcars", &keys, 6.0), &keys, 50.0, 5);
        assert_eq!(got.first().map(String::as_str), Some("lcars"), "{got:?}");
    }

    #[test]
    fn a_short_stroke_is_nothing_long() {
        let keys = layout();
        let got = decode(&[(25.0, 23.0), (30.0, 25.0)], &keys, 50.0, 3);
        assert!(got.iter().all(|w| w.len() <= 3), "{got:?}");
    }
}
