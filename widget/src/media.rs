//! Sound and video in the viewer: MP3, WAV, MP4 (and M4A, MOV) played in the panel. Decoded by remade_ffmpeg_rs's
//! own crates (github.com/Remade-With-Rust/remade_ffmpeg_rs: MP4/MP3/WAV read, H.264, AAC, MP3 and PCM decoded, all
//! in Rust). The sound is decoded whole first (fast: hundreds of times real time) and played by the system as one
//! WAV from where it is (pw-play; the phone's MediaPlayer; the page's Web Audio; Windows' PlaySound); the pictures are
//! decoded as it plays, a few ahead, from the keyframe before where it starts, and the one due by the clock is shown.

use super::*;
use rff_codec::{CodecParams, CodecRegistry, Decoder};
use rff_core::{Frame, MediaType, PixelFormat};
use rff_format::{FormatRegistry, Stream};
use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Played in the panel
pub(crate) fn is_media(p: &std::path::Path) -> bool {
    matches!(ext(p).as_str(), "mp3" | "wav" | "mp4" | "m4a" | "m4v" | "mov")
}

fn ext(p: &std::path::Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn registries() -> (CodecRegistry, FormatRegistry) {
    let mut c = CodecRegistry::new();
    rff_codec_h264::register(&mut c);
    rff_codec_aac::register(&mut c);
    rff_codec_mp3::register(&mut c);
    rff_codec_pcm::register(&mut c);
    let mut f = FormatRegistry::new();
    rff_format_mp4::register(&mut f);
    rff_format_mp3::register(&mut f);
    rff_format_wav::register(&mut f);
    (c, f)
}

fn open(path: &std::path::Path, formats: &FormatRegistry) -> Result<(Box<dyn rff_format::Demuxer>, Vec<Stream>), String> {
    let e = match ext(path).as_str() {
        "m4a" | "m4v" | "mov" => "mp4".to_string(),
        e => e.to_string(),
    };
    let name = formats.by_extension(&e).map(|f| f.name.to_string()).ok_or_else(|| format!("no reader for .{e}"))?;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut dm = formats.open_demuxer_seekable(&name, Box::new(std::io::BufReader::new(file))).map_err(|e| e.to_string())?;
    let streams = dm.read_header().map_err(|e| e.to_string())?;
    Ok((dm, streams))
}

fn decoder(codecs: &CodecRegistry, s: &Stream) -> Result<Box<dyn Decoder>, String> {
    let mut d = codecs.find_decoder(s.codec_id).map_err(|_| format!("{:?} is not one it can play", s.codec_id))?;
    d.configure(&CodecParams { codec_id: s.codec_id, width: s.width, height: s.height, pixel_format: s.pixel_format, sample_rate: s.sample_rate, channels: s.channels, sample_format: s.sample_format, extradata: s.extradata.clone() })
        .map_err(|e| e.to_string())?;
    Ok(d)
}

fn secs(pts: i64, s: &Stream) -> f64 {
    pts as f64 * s.time_base.num as f64 / s.time_base.den.max(1) as f64
}

/// The sound, decoded: 16-bit, one or two channels interleaved
struct Pcm {
    rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

impl Pcm {
    fn secs(&self) -> f64 {
        self.samples.len() as f64 / self.channels.max(1) as f64 / self.rate.max(1) as f64
    }

    /// A WAV of what is from `from` seconds on
    fn wav_from(&self, from: f64) -> Vec<u8> {
        let ch = self.channels.max(1) as usize;
        let start = ((from * self.rate as f64) as usize * ch).min(self.samples.len());
        let data = &self.samples[start..];
        let mut w = Vec::with_capacity(44 + data.len() * 2);
        let n = (data.len() * 2) as u32;
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + n).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&(ch as u16).to_le_bytes());
        w.extend_from_slice(&self.rate.to_le_bytes());
        w.extend_from_slice(&(self.rate * ch as u32 * 2).to_le_bytes());
        w.extend_from_slice(&(ch as u16 * 2).to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&n.to_le_bytes());
        for s in data {
            w.extend_from_slice(&s.to_le_bytes());
        }
        w
    }
}

/// A frame ready to draw: when it is due (seconds), its size, Cairo's ARGB32 rows
pub(crate) struct Pic {
    t: f64,
    w: i32,
    h: i32,
    data: Vec<u8>,
}

/// What a viewer's player shares with its threads
struct Shared {
    pcm: Mutex<Option<Result<Pcm, String>>>,
    frames: Mutex<VecDeque<Pic>>,
    error: Mutex<Option<String>>,
    /// bumped by every pause, seek and close: a thread from before lets go
    epoch: AtomicU64,
}

pub(crate) struct Player {
    path: PathBuf,
    /// "MP3", "WAV", "MP4"...
    pub(crate) kind: String,
    /// the pictures' size, if it has any
    pub(crate) video: Option<(u32, u32)>,
    has_audio: bool,
    duration: f64,
    shared: Arc<Shared>,
    /// playing: since when, from where (seconds); else paused at `at`
    since: Option<(Instant, f64)>,
    at: f64,
    /// the picture on screen, and when it was due
    shown: std::cell::RefCell<Option<(f64, cairo::ImageSurface)>>,
    /// PLAY pressed while the sound was still being decoded: from where, once it is
    pending: Option<f64>,
}

impl Player {
    pub(crate) fn new(path: &std::path::Path) -> Option<Player> {
        let (_, formats) = registries();
        let (_, streams) = open(path, &formats).ok()?;
        let v = streams.iter().find(|s| s.media_type == MediaType::Video);
        let a = streams.iter().find(|s| s.media_type == MediaType::Audio);
        if v.is_none() && a.is_none() {
            return None;
        }
        let dur = |s: &Stream| s.duration.map(|d| secs(d, s)).unwrap_or(0.0);
        let duration = streams.iter().map(dur).fold(0.0, f64::max);
        let shared = Arc::new(Shared { pcm: Mutex::new(None), frames: Mutex::new(VecDeque::new()), error: Mutex::new(None), epoch: AtomicU64::new(0) });
        // the sound decoded whole, at once (playing waits for it)
        if a.is_some() {
            let (sh, p) = (shared.clone(), path.to_path_buf());
            std::thread::spawn(move || {
                let r = decode_audio(&p);
                *sh.pcm.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            });
        }
        Some(Player {
            path: path.to_path_buf(),
            kind: match ext(path).as_str() {
                "m4a" => "M4A".into(),
                e => e.to_uppercase(),
            },
            video: v.map(|s| (s.width, s.height)),
            has_audio: a.is_some(),
            duration,
            shared,
            since: None,
            at: 0.0,
            shown: std::cell::RefCell::new(None),
            pending: None,
        })
    }

    /// How long it is (from the sound once decoded, if the file did not say)
    pub(crate) fn duration(&self) -> f64 {
        if self.duration > 0.0 {
            return self.duration;
        }
        match &*self.shared.pcm.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(p)) => p.secs(),
            _ => 0.0,
        }
    }

    /// Where it is (seconds)
    pub(crate) fn position(&self) -> f64 {
        let p = match self.since {
            Some((t0, from)) => from + t0.elapsed().as_secs_f64(),
            None => self.at,
        };
        let d = self.duration();
        if d > 0.0 { p.min(d) } else { p }
    }

    pub(crate) fn playing(&self) -> bool {
        self.since.is_some()
    }

    /// PLAY pressed, waiting for the sound to be decoded
    pub(crate) fn starting(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn error(&self) -> Option<String> {
        if let Some(Err(e)) = &*self.shared.pcm.lock().unwrap_or_else(|e| e.into_inner()) {
            return Some(e.clone());
        }
        self.shared.error.lock().ok().and_then(|e| e.clone())
    }

    /// Still decoding the sound: PLAY waits
    pub(crate) fn loading(&self) -> bool {
        self.has_audio && self.shared.pcm.lock().map(|p| p.is_none()).unwrap_or(false)
    }

    /// Called each frame: ended (at the end, it stops there); a play asked for while the sound was decoding starts
    pub(crate) fn tick(&mut self) -> bool {
        if let Some(from) = self.pending.filter(|_| !self.loading()) {
            self.pending = None;
            self.play(from);
            return true;
        }
        if self.playing() && self.duration() > 0.0 && self.position() >= self.duration() - 0.02 {
            self.pause();
            self.at = 0.0;
            *self.shown.borrow_mut() = None;
            return true;
        }
        false
    }

    pub(crate) fn toggle(&mut self) {
        if self.playing() {
            self.pause()
        } else {
            let from = if self.duration() > 0.0 && self.at >= self.duration() - 0.05 { 0.0 } else { self.at };
            self.play(from)
        }
    }

    pub(crate) fn pause(&mut self) {
        self.pending = None;
        self.at = self.position();
        self.since = None;
        self.shared.epoch.fetch_add(1, Ordering::Relaxed);
        stop_sound();
    }

    /// Play from `from` seconds (a seek: paused or playing alike)
    pub(crate) fn play(&mut self, from: f64) {
        // (the length is not known until the sound is decoded: not held to it before)
        let d = self.duration();
        let from = if d > 0.0 { from.clamp(0.0, d) } else { from.max(0.0) };
        if self.loading() {
            self.pending = Some(from);
            return;
        }
        self.shared.epoch.fetch_add(1, Ordering::Relaxed);
        stop_sound();
        self.shared.frames.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self.shown.borrow_mut() = None;
        let epoch = self.shared.epoch.load(Ordering::Relaxed);
        if self.has_audio {
            // the sound: not decoded yet, wait for it (a moment); then all from `from` as one WAV
            let wav = self.shared.pcm.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|r| r.as_ref().ok().map(|p| p.wav_from(from)));
            if let Some(w) = wav {
                play_sound(w);
            }
        }
        if self.video.is_some() {
            let (sh, p) = (self.shared.clone(), self.path.clone());
            std::thread::spawn(move || {
                if let Err(e) = decode_video(&p, from, &sh, epoch) {
                    *sh.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                }
            });
        }
        self.since = Some((Instant::now(), from));
        self.at = from;
    }

    /// Seek to a part of the way through (0-1), playing on if it was
    pub(crate) fn seek(&mut self, frac: f64) {
        let to = frac.clamp(0.0, 1.0) * self.duration();
        if self.playing() {
            self.play(to);
        } else {
            self.at = to;
            // paused: the picture there shown (decoded to it, then held)
            if self.video.is_some() {
                self.play(to);
                self.since = None;
                self.at = to;
                stop_sound();
            }
        }
    }

    /// The picture due now (the newest at or before the clock; the first one while it is still coming)
    pub(crate) fn picture(&self) -> Option<cairo::ImageSurface> {
        let now = self.position();
        let mut q = self.shared.frames.lock().unwrap_or_else(|e| e.into_inner());
        let mut due = None;
        while q.front().is_some_and(|p| p.t <= now + 0.01) {
            due = q.pop_front();
        }
        if due.is_none() && self.shown.borrow().is_none() {
            due = q.pop_front();
        }
        drop(q);
        if let Some(p) = due {
            let stride = p.w * 4;
            if let Ok(s) = cairo::ImageSurface::create_for_data(p.data, cairo::Format::ARgb32, p.w, p.h, stride) {
                *self.shown.borrow_mut() = Some((p.t, s));
            }
        }
        self.shown.borrow().as_ref().map(|(_, s)| s.clone())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.epoch.fetch_add(1, Ordering::Relaxed);
        stop_sound();
    }
}

/// All the sound, as 16-bit (more than two channels: the first two)
fn decode_audio(path: &std::path::Path) -> Result<Pcm, String> {
    let (codecs, formats) = registries();
    let (mut dm, streams) = open(path, &formats)?;
    let s = streams.iter().find(|s| s.media_type == MediaType::Audio).ok_or("no sound")?;
    let idx = s.index;
    dm.set_discard(&streams.iter().map(|x| x.index != idx).collect::<Vec<_>>());
    let mut d = decoder(&codecs, s)?;
    let mut pcm = Pcm { rate: s.sample_rate.max(1), channels: s.channels.clamp(1, 2), samples: Vec::new() };
    let mut take = |f: Frame, pcm: &mut Pcm| {
        if let Frame::Audio(a) = f {
            pcm.rate = a.sample_rate.max(1);
            let ch = a.channels.max(1) as usize;
            pcm.channels = ch.min(2) as u16;
            let keep = ch.min(2);
            use rff_core::SampleFormat as F;
            for i in 0..a.samples {
                for c in 0..keep {
                    let v: f32 = match a.format {
                        F::S16 => a.planes[0].get((i * ch + c) * 2..(i * ch + c) * 2 + 2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).unwrap_or(0.0),
                        F::F32 => a.planes[0].get((i * ch + c) * 4..(i * ch + c) * 4 + 4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0.0),
                        F::F32Planar => a.planes.get(c).and_then(|p| p.get(i * 4..i * 4 + 4)).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0.0),
                        F::S32 => a.planes[0].get((i * ch + c) * 4..(i * ch + c) * 4 + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0).unwrap_or(0.0),
                        F::U8 => a.planes[0].get(i * ch + c).map(|&b| (b as f32 - 128.0) / 128.0).unwrap_or(0.0),
                        _ => 0.0,
                    };
                    pcm.samples.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
                }
            }
        }
    };
    loop {
        let p = match dm.read_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if p.stream_index != idx || d.send_packet(&p).is_err() {
            continue;
        }
        while let Ok(f) = d.receive_frame() {
            take(f, &mut pcm);
        }
    }
    d.flush();
    while let Ok(f) = d.receive_frame() {
        take(f, &mut pcm);
    }
    if pcm.samples.is_empty() {
        return Err("no sound could be read from it".into());
    }
    Ok(pcm)
}

/// The pictures from `from` on (from the keyframe before it, those before `from` passed over), a few ahead of the
/// clock, until the epoch moves on
fn decode_video(path: &std::path::Path, from: f64, sh: &Shared, epoch: u64) -> Result<(), String> {
    let (codecs, formats) = registries();
    let (mut dm, streams) = open(path, &formats)?;
    let s = streams.iter().find(|s| s.media_type == MediaType::Video).ok_or("no pictures")?.clone();
    let idx = s.index;
    dm.set_discard(&streams.iter().map(|x| x.index != idx).collect::<Vec<_>>());
    let mut d = decoder(&codecs, &s)?;
    let live = || sh.epoch.load(Ordering::Relaxed) == epoch;
    let mut push = |f: Frame| -> bool {
        let Frame::Video(v) = f else { return true };
        let t = v.pts.map(|p| secs(p, &s)).unwrap_or(0.0);
        // decoded from the keyframe, shown from where it starts
        if t + 0.001 < from {
            return true;
        }
        let Some(pic) = to_argb(&v, t) else {
            *sh.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("pictures in {:?} are not shown yet", v.format));
            return false;
        };
        // a few ahead: wait while the queue is full
        loop {
            if !live() {
                return false;
            }
            if sh.frames.lock().map(|q| q.len() < 8).unwrap_or(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        sh.frames.lock().unwrap_or_else(|e| e.into_inner()).push_back(pic);
        true
    };
    // from the keyframe at or before `from` (an MP4 has the index), else from the start
    let start_pts = (from * s.time_base.den as f64 / s.time_base.num.max(1) as f64) as i64;
    let indexed = dm.sample_index().and_then(|ix| ix.sync_at_or_before(idx, start_pts).map(|k| (k, ix.sample_count(idx))));
    if let Some((k, n)) = indexed {
        for i in k..n {
            if !live() {
                return Ok(());
            }
            let Some(p) = dm.sample_index().and_then(|ix| ix.read_sample(idx, i).ok()) else { break };
            if d.send_packet(&p).is_err() {
                continue;
            }
            while let Ok(f) = d.receive_frame() {
                if !push(f) {
                    return Ok(());
                }
            }
        }
    } else {
        loop {
            if !live() {
                return Ok(());
            }
            let Ok(p) = dm.read_packet() else { break };
            if p.stream_index != idx || d.send_packet(&p).is_err() {
                continue;
            }
            while let Ok(f) = d.receive_frame() {
                if !push(f) {
                    return Ok(());
                }
            }
        }
    }
    d.flush();
    while let Ok(f) = d.receive_frame() {
        if !push(f) {
            break;
        }
    }
    Ok(())
}

/// A decoded picture as Cairo's ARGB32 (made smaller, by whole steps, to at most 1280 wide); 8-bit 4:2:0, 4:2:2,
/// 4:4:4 (BT.601, limited range)
fn to_argb(v: &rff_core::VideoFrame, t: f64) -> Option<Pic> {
    let (sx, sy) = match v.format {
        PixelFormat::Yuv420p => (2, 2),
        PixelFormat::Yuv422p => (2, 1),
        PixelFormat::Yuv444p => (1, 1),
        _ => return None,
    };
    let (w, h) = (v.width as usize, v.height as usize);
    let step = w.div_ceil(1280).max(1);
    let (ow, oh) = (w / step, h / step);
    if ow == 0 || oh == 0 || v.planes.len() < 3 {
        return None;
    }
    let (yp, up, vp) = (&v.planes[0], &v.planes[1], &v.planes[2]);
    let (ys, us, vs) = (v.strides[0], v.strides[1], v.strides[2]);
    let mut data = vec![0u8; ow * oh * 4];
    for oy in 0..oh {
        let y = oy * step;
        let row = &mut data[oy * ow * 4..(oy + 1) * ow * 4];
        for ox in 0..ow {
            let x = ox * step;
            let yy = *yp.get(y * ys + x).unwrap_or(&16) as i32 - 16;
            let u = *up.get((y / sy) * us + x / sx).unwrap_or(&128) as i32 - 128;
            let vv = *vp.get((y / sy) * vs + x / sx).unwrap_or(&128) as i32 - 128;
            let c = 298 * yy;
            let r = ((c + 409 * vv + 128) >> 8).clamp(0, 255) as u8;
            let g = ((c - 100 * u - 208 * vv + 128) >> 8).clamp(0, 255) as u8;
            let b = ((c + 516 * u + 128) >> 8).clamp(0, 255) as u8;
            // (Cairo's ARGB32, in memory on a little-endian machine: B, G, R, A)
            row[ox * 4..ox * 4 + 4].copy_from_slice(&[b, g, r, 255]);
        }
    }
    Some(Pic { t, w: ow as i32, h: oh as i32, data })
}

/// Seconds as m:ss (h:mm:ss past an hour)
pub(crate) fn clock_of(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// ---- the sound, by the system ------------------------------------------------------------------------------------

#[cfg(linux_desk)]
static CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

/// Silent (a snapshot): what would be heard is not played
pub(crate) static MUTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn play_sound(wav: Vec<u8>) {
    if MUTE.load(Ordering::Relaxed) {
        return;
    }
    #[cfg(linux_desk)]
    {
        let path = runtime_dir().join("agents-widget-media.wav");
        if fs::write(&path, wav).is_ok() {
            if let Ok(c) = Command::new("pw-play").arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                *CHILD.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
            }
        }
    }
    #[cfg(droid)]
    {
        let path = runtime_dir().join("agents-widget-media.wav");
        if fs::write(&path, wav).is_ok() {
            android::media_play(&path);
        }
    }
    #[cfg(windows)]
    win::media_play(wav);
    #[cfg(web)]
    web::media_play(&wav);
}

fn stop_sound() {
    #[cfg(linux_desk)]
    if let Some(mut c) = CHILD.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    #[cfg(droid)]
    android::media_stop();
    #[cfg(windows)]
    win::media_stop();
    #[cfg(web)]
    web::media_stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_is_read_played_from_a_point_and_timed() {
        // a second of a tone, 8 kHz mono
        let n = 8000u32;
        let mut w = Pcm { rate: n, channels: 1, samples: (0..n).map(|i| ((i as f32 * 0.3).sin() * 9000.0) as i16).collect() }.wav_from(0.0);
        let dir = std::env::temp_dir().join(format!("agents-widget-media-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("tone.wav");
        fs::write(&p, &w).unwrap();
        let pcm = decode_audio(&p).unwrap();
        assert_eq!((pcm.rate, pcm.channels, pcm.samples.len()), (n, 1, n as usize));
        assert!((pcm.secs() - 1.0).abs() < 1e-6);
        w = pcm.wav_from(0.5);
        assert_eq!(w.len(), 44 + n as usize);
        assert_eq!(clock_of(75.0), "1:15");
        assert!(is_media(&p) && !is_media(std::path::Path::new("a.txt")));
        let _ = fs::remove_dir_all(&dir);
    }
}
