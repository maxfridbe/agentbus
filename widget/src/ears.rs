//! Speech to text on Android, as sttme does it on Linux: Whisper `base` run by whisper.cpp, on the phone itself (the
//! audio goes nowhere). The app records (PanelActivity), this keeps the 20 ms frames, drives the trace and writes the
//! words. The model is fetched by the app on the first TALK.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use super::{Conditioner, TALK_RMS};

/// one recording at most: Whisper's window
const MOST: usize = 29 * 16000;

#[derive(Default)]
pub(crate) struct Ear {
    cond: Option<Conditioner>,
    pcm: Vec<i16>,
    sum: f64,
    /// 20 ms frames since the voice was last heard, and whether it ever was
    quiet: usize,
    spoke: bool,
}

impl Ear {
    /// A frame of the microphone: its loudness (for the trace), and whether that is enough (silence after speech, no
    /// speech at all, or the window full)
    pub(crate) fn hear(&mut self, frame: &[i16]) -> (f32, bool) {
        let cond = self.cond.get_or_insert_with(Conditioner::new);
        let mut sq = 0.0;
        for s in frame {
            let v = cond.process(*s as f64 / 32768.0);
            sq += v * v;
            self.pcm.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
        self.sum += sq;
        let rms = (sq / frame.len().max(1) as f64).sqrt();
        // (the first 0.9 s hold the phone's own listening cue: not taken for the speaker's voice)
        if rms > TALK_RMS * 1.5 && self.pcm.len() > 14400 {
            (self.spoke, self.quiet) = (true, 0);
        } else {
            self.quiet += 1;
        }
        let enough = (self.spoke && self.quiet > 125) || (!self.spoke && self.quiet > 400) || self.pcm.len() >= MOST;
        (rms as f32, enough)
    }

    /// The recording, or nothing when it was too quiet to send (Whisper makes words up for silence)
    pub(crate) fn take(self) -> Option<Vec<f32>> {
        let rms = (self.sum / self.pcm.len().max(1) as f64).sqrt();
        (self.pcm.len() >= 8000 && rms >= TALK_RMS).then(|| self.pcm.iter().map(|s| *s as f32 / 32768.0).collect())
    }
}

/// the model, kept in memory between presses
static MODEL: Mutex<Option<(PathBuf, WhisperContext)>> = Mutex::new(None);

pub(crate) fn transcribe(model: &Path, samples: &[f32]) -> Result<String, String> {
    let mut kept = MODEL.lock().unwrap_or_else(|e| e.into_inner());
    if kept.as_ref().is_none_or(|(p, _)| p != model) {
        let ctx = WhisperContext::new_with_params(model, WhisperContextParameters::default()).map_err(|e| format!("the speech model would not load: {e}"))?;
        *kept = Some((model.to_path_buf(), ctx));
    }
    let Some((_, ctx)) = kept.as_ref() else { return Err("no speech model".into()) };
    let mut state = ctx.create_state().map_err(|e| format!("speech to text: {e}"))?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    // (a phone's fast cores are about half of them)
    params.set_n_threads(std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(2, 6)) as i32);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_no_context(true);
    // as sttme: the audio context shrunk to the clip, or 3 s costs as much as 30
    let secs = samples.len() as f64 / 16000.0;
    if secs < 29.0 {
        params.set_audio_ctx(((secs * 50.0).ceil() as i32 + 256).min(1500));
    }
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    params.set_language(Some("en"));
    state.full(params, samples).map_err(|e| format!("speech to text: {e}"))?;
    let mut text = String::new();
    for seg in state.as_iter() {
        if seg.no_speech_probability() > 0.85 {
            continue;
        }
        let s = seg.to_str_lossy().unwrap_or_default();
        let s = s.trim();
        // (a whole segment in brackets is Whisper naming a sound, not words)
        if s.is_empty() || (s.starts_with('[') && s.ends_with(']')) || (s.starts_with('(') && s.ends_with(')')) {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(s);
    }
    Ok(text)
}
