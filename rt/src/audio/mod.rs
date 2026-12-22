//! Audio for games: decoded sounds and streamed music, a software mixer with buses, and an
//! output backend chosen at run time.
//!
//! * `decode.rs` — WAV (built-in parser), OGG Vorbis and MP3 (symphonia, pure Rust).
//! * this file — sounds/voices/buses, the mixer, and the `__audio_*` builtins.
//! * `output.rs` — where the mix goes: PulseAudio (libpulse-simple) or ALSA (libasound),
//!   both **loaded at run time** with dlopen so executables need no new link-time libraries;
//!   cpal (WASAPI / CoreAudio) on Windows and macOS; a silent clock when there is no device;
//!   or a WAV recorder (`FIREFLY_AUDIO_OUT=out.wav`) advanced by game time, for tests.
//!
//! The Firefly side (`src/std/audio.ffx`) does positional maths (gain/pan from the listener),
//! so the runtime only knows volume, pitch, pan and buses per voice.

pub mod decode;
mod output;

use crate::text::{text};
use decode::{Pcm, Stream};
use std::sync::{Arc, Mutex, OnceLock};

pub const OUT_RATE: u32 = 48000;
pub const BUSES: usize = 8;

enum SoundData {
    Pcm(Arc<Pcm>),
    /// file bytes + extension: each voice gets its own incremental decoder
    Stream(Arc<Vec<u8>>, String, u32, u16, f64),
}

enum Source {
    Pcm(Arc<Pcm>),
    Stream { dec: Box<Stream>, buf: Vec<f32>, start: u64, eof: bool },
}

struct Voice {
    id: i64,
    src: Source,
    rate: u32,
    channels: u16,
    pos: f64,
    bus: usize,
    vol: f32,
    pitch: f32,
    pan: f32,
    /// smoothed gains (avoid clicks when volume/pan change)
    gl: f32,
    gr: f32,
    looping: bool,
    paused: bool,
    done: bool,
}

pub struct Mixer {
    sounds: Vec<SoundData>,
    voices: Vec<Voice>,
    next_voice: i64,
    buses: [f32; BUSES],
    /// frames mixed so far (recorder / device clock)
    pub mixed: u64,
}

impl Mixer {
    fn new() -> Mixer {
        Mixer { sounds: Vec::new(), voices: Vec::new(), next_voice: 1, buses: [1.0; BUSES], mixed: 0 }
    }

    /// Mix `out.len() / 2` stereo frames at OUT_RATE (overwrites `out`).
    pub fn mix(&mut self, out: &mut [f32]) {
        for x in out.iter_mut() {
            *x = 0.0;
        }
        let frames = out.len() / 2;
        let master = self.buses[0];
        for v in self.voices.iter_mut() {
            if v.done || v.paused {
                continue;
            }
            let bus = if v.bus < BUSES && v.bus != 0 { self.buses[v.bus] } else { 1.0 };
            let g = v.vol * bus * master;
            // balance pan: the far side fades out, the near side stays at full gain
            let tl = g * (1.0 - v.pan).min(1.0);
            let tr = g * (1.0 + v.pan).min(1.0);
            let step = v.rate as f64 / OUT_RATE as f64 * v.pitch.max(0.01) as f64;
            let ch = v.channels.max(1) as usize;
            for f in 0..frames {
                let (l, r) = match v.sample(v.pos, ch) {
                    Some(s) => s,
                    None => {
                        v.done = true;
                        break;
                    }
                };
                // ~1 ms smoothing of gain changes
                v.gl += (tl - v.gl) * (1.0 / 48.0);
                v.gr += (tr - v.gr) * (1.0 / 48.0);
                out[f * 2] += l * v.gl;
                out[f * 2 + 1] += r * v.gr;
                v.pos += step;
                if let Source::Pcm(p) = &v.src {
                    let n = p.frames() as f64;
                    if v.looping && n > 0.0 && v.pos >= n {
                        v.pos -= n;
                    }
                }
            }
        }
        self.voices.retain(|v| !v.done);
        self.mixed += frames as u64;
    }

    fn voice(&mut self, id: i64) -> Option<&mut Voice> {
        self.voices.iter_mut().find(|v| v.id == id)
    }
}

impl Voice {
    /// Linear-interpolated (left, right) at fractional frame `pos`; None at the end.
    fn sample(&mut self, pos: f64, ch: usize) -> Option<(f32, f32)> {
        let i = pos.floor() as u64;
        let t = (pos - i as f64) as f32;
        let a = self.frame(i, ch)?;
        let b = self.frame(i + 1, ch).unwrap_or(a);
        Some((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
    }

    fn frame(&mut self, i: u64, ch: usize) -> Option<(f32, f32)> {
        let looping = self.looping;
        match &mut self.src {
            Source::Pcm(p) => {
                let n = p.frames() as u64;
                if n == 0 || (i >= n && !looping) {
                    return None;
                }
                let o = (i % n) as usize * ch;
                let l = p.data[o];
                let r = if ch > 1 { p.data[o + 1] } else { l };
                Some((l, r))
            }
            Source::Stream { dec, buf, start, eof } => {
                if i < *start {
                    return Some((0.0, 0.0));
                }
                // drop what has been played (keep one frame for interpolation)
                let played = ((i.saturating_sub(1)).saturating_sub(*start) as usize).min(buf.len() / ch);
                if played >= 4096 {
                    buf.drain(..played * ch);
                    *start += played as u64;
                }
                let mut rewinds = 0;
                while ((i - *start) as usize + 1) * ch > buf.len() {
                    if *eof {
                        return None;
                    }
                    match dec.next(buf) {
                        Ok(true) => {}
                        _ => {
                            rewinds += 1;
                            if looping && rewinds < 2 && dec.rewind().is_ok() {
                                continue;
                            }
                            *eof = true;
                            return None;
                        }
                    }
                }
                let o = ((i - *start) as usize) * ch;
                let l = buf[o];
                let r = if ch > 1 { buf[o + 1] } else { l };
                Some((l, r))
            }
        }
    }
}

pub fn mixer() -> &'static Mutex<Mixer> {
    static M: OnceLock<Mutex<Mixer>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(Mixer::new()))
}

fn lock() -> std::sync::MutexGuard<'static, Mixer> {
    mixer().lock().unwrap_or_else(|e| e.into_inner())
}

fn ext_of(p: &str) -> String {
    std::path::Path::new(p).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn load(path: &str, stream: bool) -> Result<SoundData, String> {
    let bytes = Arc::new(crate::assets::read(path)?);
    let ext = ext_of(path);
    if let Some(w) = decode::wav(&bytes) {
        return Ok(SoundData::Pcm(Arc::new(w?)));
    }
    if stream {
        let s = Stream::open(bytes.clone(), &ext)?;
        // duration: decode once to count frames (cheap compared with playback; done lazily would
        // need seeking support for every format)
        let dur = {
            let mut t = Stream::open(bytes.clone(), &ext)?;
            let mut n = 0usize;
            let mut buf = Vec::new();
            while t.next(&mut buf)? {
                n += buf.len();
                buf.clear();
            }
            n as f64 / s.channels.max(1) as f64 / s.rate.max(1) as f64
        };
        return Ok(SoundData::Stream(bytes, ext, s.rate, s.channels, dur));
    }
    Ok(SoundData::Pcm(Arc::new(decode::decode_all(bytes, &ext)?)))
}

fn add_sound(d: SoundData) -> i64 {
    output::ensure_started();
    let mut m = lock();
    m.sounds.push(d);
    m.sounds.len() as i64
}

fn float_arr<'a>(a: i64) -> &'a [f64] {
    if a == 0 {
        return &[];
    }
    unsafe {
        let len = *(a as *const i64);
        std::slice::from_raw_parts((a as *const f64).add(1), len.max(0) as usize)
    }
}

crate::rt_functions! { table_audio;
    fn firefly_audio_load(path: i64, stream: i64) -> i64 {
        let p = text(path).into_owned();
        match load(&p, stream != 0) {
            Ok(d) => add_sound(d),
            Err(e) => {
                crate::sys::set_err(e);
                0
            }
        }
    }
    fn firefly_audio_samples(arr: i64, channels: i64, rate: i64) -> i64 {
        let data: Vec<f32> = float_arr(arr).iter().map(|&x| x as f32).collect();
        add_sound(SoundData::Pcm(Arc::new(Pcm { rate: rate.clamp(1, 384000) as u32, channels: channels.clamp(1, 2) as u16, data })))
    }
    fn firefly_audio_play(snd: i64, bus: i64, vol: f64, pitch: f64, pan: f64, looping: i64) -> i64 {
        let mut m = lock();
        let Some(sd) = (snd >= 1).then(|| m.sounds.get(snd as usize - 1)).flatten() else { return 0 };
        let (src, rate, channels) = match sd {
            SoundData::Pcm(p) => (Source::Pcm(p.clone()), p.rate, p.channels),
            SoundData::Stream(b, ext, rate, ch, _) => match Stream::open(b.clone(), ext) {
                Ok(dec) => (Source::Stream { dec: Box::new(dec), buf: Vec::new(), start: 0, eof: false }, *rate, *ch),
                Err(_) => return 0,
            },
        };
        let id = m.next_voice;
        m.next_voice += 1;
        let (vol, pan) = (vol.max(0.0) as f32, pan.clamp(-1.0, 1.0) as f32);
        let g = (vol * (1.0 - pan).min(1.0), vol * (1.0 + pan).min(1.0));
        m.voices.push(Voice { id, src, rate, channels, pos: 0.0, bus: bus.clamp(0, BUSES as i64 - 1) as usize, vol, pitch: pitch.max(0.01) as f32, pan, gl: g.0, gr: g.1, looping: looping != 0, paused: false, done: false });
        id
    }
    // prop: 0 volume, 1 pitch, 2 pan, 3 paused, 4 stop, 5 looping
    fn firefly_audio_voice(id: i64, prop: i64, v: f64) {
        let mut m = lock();
        if let Some(x) = m.voice(id) {
            match prop {
                0 => x.vol = v.max(0.0) as f32,
                1 => x.pitch = v.max(0.01) as f32,
                2 => x.pan = v.clamp(-1.0, 1.0) as f32,
                3 => x.paused = v != 0.0,
                4 => x.done = true,
                5 => x.looping = v != 0.0,
                _ => {}
            }
        }
    }
    // 0 finished/unknown, 1 playing, 2 paused
    fn firefly_audio_voice_state(id: i64) -> i64 {
        let mut m = lock();
        match m.voice(id) {
            Some(v) if v.done => 0,
            Some(v) if v.paused => 2,
            Some(_) => 1,
            None => 0,
        }
    }
    fn firefly_audio_bus(bus: i64, v: f64) {
        if (0..BUSES as i64).contains(&bus) {
            lock().buses[bus as usize] = v.max(0.0) as f32;
        }
    }
    // 0 duration (s), 1 channels, 2 rate; snd 0: 9 = seconds recorded/mixed, 8 = active voices
    fn firefly_audio_info(snd: i64, which: i64) -> f64 {
        let m = lock();
        if snd == 0 {
            return match which {
                9 => m.mixed as f64 / OUT_RATE as f64,
                8 => m.voices.len() as f64,
                _ => 0.0,
            };
        }
        let Some(sd) = (snd >= 1).then(|| m.sounds.get(snd as usize - 1)).flatten() else { return 0.0 };
        match (sd, which) {
            (SoundData::Pcm(p), 0) => p.frames() as f64 / p.rate as f64,
            (SoundData::Pcm(p), 1) => p.channels as f64,
            (SoundData::Pcm(p), 2) => p.rate as f64,
            (SoundData::Stream(_, _, _, _, d), 0) => *d,
            (SoundData::Stream(_, _, _, c, _), 1) => *c as f64,
            (SoundData::Stream(_, _, r, _, _), 2) => *r as f64,
            _ => 0.0,
        }
    }
    // Game time passed: drives the WAV recorder (FIREFLY_AUDIO_OUT); no-op otherwise.
    fn firefly_audio_advance(secs: f64) {
        output::advance(secs);
    }
}
