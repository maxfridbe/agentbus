//! The panel's voice: piper-lcars (github.com/maxfridbe/piper-lcars - the LCARS computer voice, a Piper model in pure
//! Rust, built into the panel) reading aloud. SPEAK in the viewer reads what is open; NARRATE (the menu) reads each
//! message as it arrives (whole, up to some two minutes of it) - "Message from NAME. ..." and, when the one before was the same sender's and is still being
//! read (or only just was), "Message continues. ...".
//!
//! Two threads: one makes the speech a few sentences at a time, the other plays it (the next made while one plays);
//! STOP drops what waits and cuts off what is playing. The voice (some 28 MB) is read in the first time it speaks.

use super::*;
use std::sync::atomic::AtomicU64;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Instant;

static NARRATE: AtomicBool = AtomicBool::new(false);
/// How fast it speaks: VOICE SPEED (the menu, 95% at first) of piper-lcars's own LCARS pace (its default speed, 0.85)
pub(crate) fn speed() -> f32 {
    0.85 * VOICE_SPEED.load(Ordering::Relaxed).clamp(50, 150) as f32 / 100.0
}
/// What is being read: bumped by STOP, so all from before is let go
static EPOCH: AtomicU64 = AtomicU64::new(0);
/// Pieces made or waiting to be, not yet played
static PENDING: AtomicU64 = AtomicU64::new(0);
static JOBS: OnceLock<Mutex<mpsc::Sender<(u64, String, Tag)>>> = OnceLock::new();
/// Told when the voice falls silent (the panel redraws SPEAK)
static DONE: OnceLock<Mutex<Box<dyn Fn() + Send>>> = OnceLock::new();
/// The sender last narrated, and when
static LAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);
/// Asked to speak and nothing heard yet: since when, and how many characters the first piece has (SPEAK's underline
/// fills toward when it should start)
static WAITING: Mutex<Option<(Instant, usize)>> = Mutex::new(None);
/// Seconds it takes from asking to hearing, a character of the first piece: learned from each start (the first
/// time includes reading the voice in)
static RATE: Mutex<f64> = Mutex::new(if cfg!(web) { 0.11 } else { 0.03 });
/// Heard: playing since the first piece started, until it falls silent
static HEARD: AtomicBool = AtomicBool::new(false);
/// The message being read aloud now (NARRATE): its sender and what it says (its card and their button pulse)
static READING: Mutex<Option<(String, String)>> = Mutex::new(None);
/// Who a piece is read for: the message it is from (None: SPEAK, the viewer's text)
type Tag = Option<(String, String)>;

pub(crate) fn reading() -> Option<(String, String)> {
    READING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn set_reading(t: Tag) {
    *READING.lock().unwrap_or_else(|e| e.into_inner()) = t;
}

/// SPEAK's underline: None when silent; while waiting for the first words, how far along it should be by now (never
/// quite full); 1.0 once speaking has begun
pub(crate) fn progress() -> Option<f64> {
    if !speaking() {
        return None;
    }
    if HEARD.load(Ordering::Relaxed) {
        return Some(1.0);
    }
    let w = *WAITING.lock().unwrap_or_else(|e| e.into_inner());
    let Some((t0, chars)) = w else { return Some(1.0) };
    let eta = (chars as f64 * *RATE.lock().unwrap_or_else(|e| e.into_inner())).max(0.3);
    // eased, and held short of the end until the sound itself comes
    let u = t0.elapsed().as_secs_f64() / eta;
    Some((1.0 - (-2.2 * u).exp()).min(0.96))
}

/// Asked to speak: if silent, the wait for the first words starts now
fn wait_for(first_piece: usize) {
    if !speaking() || !HEARD.load(Ordering::Relaxed) {
        let mut w = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_none() {
            *w = Some((Instant::now(), first_piece.max(1)));
        }
    }
}

/// The first sound of what was asked: the underline full, and the rate learned from how long it took
pub(crate) fn heard() {
    if let Some((t0, chars)) = WAITING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let r = t0.elapsed().as_secs_f64() / chars as f64;
        let mut rate = RATE.lock().unwrap_or_else(|e| e.into_inner());
        *rate = (*rate * 0.5 + r * 0.5).clamp(0.002, 1.0);
    }
    HEARD.store(true, Ordering::Relaxed);
}

/// Silent again: the next request waits afresh
fn silent() {
    HEARD.store(false, Ordering::Relaxed);
    set_reading(None);
    *WAITING.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn narrating() -> bool {
    NARRATE.load(Ordering::Relaxed)
}

pub(crate) fn set_narrate(on: bool) {
    NARRATE.store(on, Ordering::Relaxed);
}

pub(crate) fn speaking() -> bool {
    PENDING.load(Ordering::Relaxed) > 0
}

/// Called (from the voice's thread) each time it falls silent
pub(crate) fn on_done(f: impl Fn() + Send + 'static) {
    let _ = DONE.set(Mutex::new(Box::new(f)));
}

/// Everything waiting dropped, what plays cut off
pub(crate) fn stop() {
    EPOCH.fetch_add(1, Ordering::Relaxed);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
    silent();
    // a page: what it was playing stops, and what was still to be made is dropped (silent at once)
    #[cfg(web)]
    {
        web::js("Module.agentbusVoiceStop && Module.agentbusVoiceStop()");
        if PENDING.swap(0, Ordering::Relaxed) > 0 {
            if let Some(f) = DONE.get() {
                (f.lock().unwrap_or_else(|e| e.into_inner()))();
            }
        }
    }
}

/// Read aloud (after what is already being read). In a page: the pieces handed to the page, whose worker makes
/// them with piper-lcars's own WebAssembly (the page never waits on it) and plays them in turn
#[cfg(web)]
pub(crate) fn say(text: &str) {
    say_as(text, None)
}

#[cfg(web)]
fn say_as(text: &str, tag: Tag) {
    // (the page plays in turn: shown as read from when it is asked)
    if tag.is_some() {
        set_reading(tag);
    }
    let text = speakable(text);
    if text.trim().is_empty() {
        return;
    }
    let parts = pieces(&text);
    wait_for(parts.first().map(|p| p.trim().len()).unwrap_or(1));
    PENDING.fetch_add(parts.len() as u64, Ordering::Relaxed);
    web::say(&parts, EPOCH.load(Ordering::Relaxed), voice_volume_arg().parse().unwrap_or(1.0));
}

/// The page finished playing a piece
#[cfg(web)]
/// The page began to play a piece of what is being read
#[cfg(web)]
pub(crate) fn started(epoch: u64) {
    if epoch == EPOCH.load(Ordering::Relaxed) && PENDING.load(Ordering::Relaxed) > 0 {
        heard();
    }
}

pub(crate) fn played(epoch: u64) {
    if epoch == EPOCH.load(Ordering::Relaxed) && PENDING.load(Ordering::Relaxed) > 0 {
        finished();
    }
}

/// Read aloud (after what is already being read)
#[cfg(not(web))]
pub(crate) fn say(text: &str) {
    say_as(text, None)
}

#[cfg(not(web))]
fn say_as(text: &str, tag: Tag) {
    let text = speakable(text);
    if text.trim().is_empty() {
        return;
    }
    let tx = JOBS.get_or_init(|| Mutex::new(start())).lock().unwrap_or_else(|e| e.into_inner()).clone();
    wait_for(pieces(&text).first().map(|p| p.trim().len()).unwrap_or(1));
    PENDING.fetch_add(1, Ordering::Relaxed);
    if tx.send((EPOCH.load(Ordering::Relaxed), text, tag)).is_err() {
        PENDING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A message arrived (NARRATE on): who it is from, then what it says (a long one, its start)
pub(crate) fn narrate(from: &str, name: &str, body: &str, file: Option<&str>) {
    if !narrating() {
        return;
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let same = last.as_ref().is_some_and(|(f, t)| f == from && (speaking() || t.elapsed() < Duration::from_secs(20)));
    *last = Some((from.to_string(), Instant::now()));
    drop(last);
    let mut said = speakable(body);
    // read whole, unless it would take more than about two minutes (some 14 characters a second at the LCARS pace)
    let most = (120.0 * 14.0 * VOICE_SPEED.load(Ordering::Relaxed).clamp(50, 150) as f64 / 100.0) as usize;
    if said.chars().count() > most {
        let cut: String = said.chars().take(most).collect();
        // at the end of a sentence, else of a word
        let end = cut.rfind(['.', '!', '?']).filter(|&i| i > most / 3).map(|i| i + 1).or_else(|| cut.rfind(' ')).unwrap_or(cut.len());
        said = format!("{} The rest is in the panel.", &cut[..end]);
    }
    if let Some(f) = file {
        said = format!("{said} With a file, {}.", shown_file_name(f));
    }
    let head = if same { "Message continues.".to_string() } else { format!("Message from {name}.") };
    say_as(&format!("{head} {said}"), Some((from.to_string(), body.to_string())));
}

/// Text as it should be heard: no Markdown marks; code, links, paths and ids said shortly (piper-lcars's own
/// collapsing), numbers and dates as words
fn speakable(t: &str) -> String {
    let mut out = String::new();
    let mut fence = false;
    for line in t.lines() {
        let l = line.trim();
        if l.starts_with("```") {
            if !fence {
                out.push_str(" A code block. ");
            }
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let l = l.trim_start_matches(['#', '>', '-', '*', '+']).trim();
        // [text](url): the text
        let mut s = String::new();
        let mut rest = l;
        while let Some(a) = rest.find('[') {
            match (rest[a..].find("]("), rest[a..].find(')')) {
                (Some(b), Some(c)) if b < c => {
                    s.push_str(&rest[..a]);
                    s.push_str(&rest[a + 1..a + b]);
                    rest = &rest[a + c + 1..];
                }
                _ => {
                    s.push_str(&rest[..=a]);
                    rest = &rest[a + 1..];
                }
            }
        }
        s.push_str(rest);
        let s = s.replace(['*', '`', '_', '|'], " ");
        if !s.trim().is_empty() {
            out.push_str(s.trim());
            // a line on its own (a heading, an item) ends where it ends
            out.push_str(if s.trim_end().ends_with(['.', '!', '?', ':', ',']) { " " } else { ". " });
        }
    }
    piper_lcars::expand_text(&piper_lcars::collapse_complex_text(&out))
}

/// A few sentences at a time (a short first piece, so it starts soon)
fn pieces(t: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in t.split_inclusive(['.', '!', '?']) {
        cur.push_str(w);
        let limit = if v.is_empty() { 120 } else { 320 };
        if cur.len() >= limit {
            v.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        v.push(cur);
    }
    v
}

#[cfg(not(web))]
fn start() -> mpsc::Sender<(u64, String, Tag)> {
    let (tx, rx) = mpsc::channel::<(u64, String, Tag)>();
    // made, then played: a piece ahead
    let (ptx, prx) = mpsc::sync_channel::<(u64, PathBuf, u64, Tag)>(1);
    std::thread::spawn(move || {
        let synth = piper_lcars::Synthesizer::new();
        let mut n = 0u64;
        for (epoch, text, tag) in rx {
            let parts = pieces(&text);
            // one counted for the text: now one for each piece (none: silent again)
            PENDING.fetch_add(parts.len() as u64, Ordering::Relaxed);
            finished();
            for p in parts {
                let wav = match (&synth, epoch == EPOCH.load(Ordering::Relaxed)) {
                    (Ok(s), true) => s.synthesize(p.trim(), &piper_lcars::SynthesisOptions { speed: speed(), ..Default::default() }).ok().and_then(|a| a.to_wav_bytes().ok()),
                    _ => None,
                };
                let Some(wav) = wav else {
                    finished();
                    continue;
                };
                n += 1;
                let path = runtime_dir().join(format!("agents-widget-voice-{}.wav", n % 4));
                if fs::write(&path, wav).is_err() {
                    finished();
                    continue;
                }
                if ptx.send((epoch, path, n, tag.clone())).is_err() {
                    return;
                }
            }
        }
    });
    std::thread::spawn(move || {
        for (epoch, path, _, tag) in prx {
            if epoch == EPOCH.load(Ordering::Relaxed) {
                set_reading(tag);
                heard();
                play_voice(&path, epoch);
            }
            finished();
        }
    });
    tx
}

fn finished() {
    if PENDING.fetch_sub(1, Ordering::Relaxed) == 1 {
        silent();
        if let Some(f) = DONE.get() {
            (f.lock().unwrap_or_else(|e| e.into_inner()))();
        }
    }
}

/// One piece played, cut off if STOP comes meanwhile (Linux: pw-play, killed; elsewhere the panel's own player,
#[cfg(not(web))]
/// which ends with the piece)
fn play_voice(path: &std::path::Path, epoch: u64) {
    let vol = voice_volume_arg();
    #[cfg(linux_desk)]
    {
        let Ok(mut c) = Command::new("pw-play").arg("--volume").arg(&vol).arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return };
        loop {
            if !matches!(c.try_wait(), Ok(None)) {
                return;
            }
            if epoch != EPOCH.load(Ordering::Relaxed) {
                let _ = c.kill();
                let _ = c.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    // the phone: a player of its own (not the sound effects' pool), waited for, stopped by STOP
    #[cfg(droid)]
    {
        if !android::voice_play(path, vol.parse().unwrap_or(1.0)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(60));
        while android::voice_playing() {
            if epoch != EPOCH.load(Ordering::Relaxed) {
                android::voice_stop();
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    #[cfg(not(any(linux_desk, droid)))]
    {
        let _ = epoch;
        play_file(path, &vol);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_said_plainly_and_cut_in_pieces() {
        let s = speakable("# Done\n\n**Built** the [release](https://x.y/z).\n```\ncode\n```\n- one\n- two");
        assert!(!s.contains('*') && !s.contains('#') && !s.contains("https"), "{s}");
        assert!(s.contains("Built the release") && s.contains("code block"), "{s}");
        let p = pieces(&"A sentence here. ".repeat(40));
        assert!(p.len() > 2 && p[0].len() < 200);
    }
}
