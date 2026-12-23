// The LCARS computer voice for the panel in a page: piper-lcars's own WebAssembly (voice/, built from the revision
// the panel pins) in a worker, so the panel never waits on it. A piece of text in, its WAV out.
import init, { init_engine, synthesize_wav } from "./voice/piper_lcars_wasm.js";

let ready = null;
self.onmessage = async (e) => {
  const { id, text, epoch, speed } = e.data;
  try {
    ready = ready || init().then(() => init_engine());
    await ready;
    if (e.data.warm) return;
    // the panel's speed (voice.rs SPEED), else piper-lcars's defaults (volume 1.2, the voice's noise 0.667 / 0.8, 0.2 s
    // between sentences); the panel has made the text speakable already
    const wav = synthesize_wav(text, speed || 0.85, 1.2, 0.667, 0.8, 0, 0.2, false, false);
    self.postMessage({ id, epoch, wav }, [wav.buffer]);
  } catch (err) {
    self.postMessage({ id, epoch, error: String(err) });
  }
};
