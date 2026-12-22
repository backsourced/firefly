//! Where the mix goes. Chosen once, when the first sound is loaded:
//!
//! * `FIREFLY_AUDIO_OUT=file.wav` — a recorder: nothing plays; `advance(secs)` (called by
//!   run_game once per frame with the frame's game time) mixes exactly that much audio and
//!   appends it to a 16-bit stereo 48 kHz WAV file. Deterministic, for tests.
//! * Linux/BSD: PulseAudio (`libpulse-simple.so.0`) or ALSA (`libasound.so.2`), opened with
//!   dlopen, fed by a mixing thread in ~10 ms chunks (~40 ms latency).
//! * Windows / macOS: cpal (WASAPI / CoreAudio).
//! * otherwise (`FIREFLY_AUDIO=none`, no server, no device): a silent clock thread so voices
//!   still advance and finish in real time.

use super::{mixer, OUT_RATE};
use std::io::{Seek, SeekFrom, Write};
use std::sync::{Mutex, Once};

struct Recorder {
    file: std::fs::File,
    frames: u64,
    acc: f64,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);
static START: Once = Once::new();

fn wav_header(frames: u64) -> Vec<u8> {
    let data = (frames * 4) as u32;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&2u16.to_le_bytes()); // stereo
    h.extend_from_slice(&OUT_RATE.to_le_bytes());
    h.extend_from_slice(&(OUT_RATE * 4).to_le_bytes());
    h.extend_from_slice(&4u16.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data.to_le_bytes());
    h
}

pub fn ensure_started() {
    START.call_once(|| {
        if let Ok(p) = std::env::var("FIREFLY_AUDIO_OUT") {
            if !p.is_empty() {
                match std::fs::File::create(&p) {
                    Ok(mut f) => {
                        let _ = f.write_all(&wav_header(0));
                        *RECORDER.lock().unwrap() = Some(Recorder { file: f, frames: 0, acc: 0.0 });
                    }
                    Err(e) => eprintln!("warning: cannot record audio to '{p}': {e}"),
                }
                return;
            }
        }
        let off = std::env::var("FIREFLY_AUDIO").map(|v| v == "none" || v == "0").unwrap_or(false);
        let _ = std::thread::Builder::new().name("firefly-audio".into()).spawn(move || {
            if !off {
                device_loop();
            }
            silent_loop();
        });
    });
}

/// Recorder: mix `secs` of audio into the WAV file.
pub fn advance(secs: f64) {
    let mut g = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = g.as_mut() else { return };
    r.acc += secs * OUT_RATE as f64;
    let n = r.acc.floor() as usize;
    if n == 0 {
        return;
    }
    r.acc -= n as f64;
    let mut buf = vec![0f32; n * 2];
    mixer().lock().unwrap_or_else(|e| e.into_inner()).mix(&mut buf);
    let mut bytes = Vec::with_capacity(n * 4);
    for x in buf {
        let v = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    r.frames += n as u64;
    let _ = r.file.write_all(&bytes);
    let _ = r.file.seek(SeekFrom::Start(0)).and_then(|_| r.file.write_all(&wav_header(r.frames)));
    let _ = r.file.seek(SeekFrom::End(0));
}

const CHUNK: usize = 480; // 10 ms at 48 kHz

fn mix_chunk(buf: &mut [f32]) {
    mixer().lock().unwrap_or_else(|e| e.into_inner()).mix(buf);
    for x in buf.iter_mut() {
        *x = x.clamp(-1.0, 1.0);
    }
}

/// No device: keep time so voices advance and end like they would on a speaker.
fn silent_loop() {
    let mut buf = vec![0f32; CHUNK * 2];
    let start = std::time::Instant::now();
    let mut frames: u64 = 0;
    loop {
        let due = (start.elapsed().as_secs_f64() * OUT_RATE as f64) as u64;
        while frames + CHUNK as u64 <= due {
            mix_chunk(&mut buf);
            frames += CHUNK as u64;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn device_loop() {
    if pulse_loop().is_err() {
        let _ = alsa_loop();
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn pulse_loop() -> Result<(), ()> {
    use std::os::raw::{c_char, c_int, c_void};
    #[repr(C)]
    struct SampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }
    #[repr(C)]
    struct BufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }
    type New = unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const SampleSpec, *const c_void, *const BufferAttr, *mut c_int) -> *mut c_void;
    type WriteF = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
    let lib = unsafe { libloading::Library::new("libpulse-simple.so.0") }.map_err(|_| ())?;
    let new: libloading::Symbol<New> = unsafe { lib.get(b"pa_simple_new\0") }.map_err(|_| ())?;
    let write: libloading::Symbol<WriteF> = unsafe { lib.get(b"pa_simple_write\0") }.map_err(|_| ())?;
    let spec = SampleSpec { format: 5 /* PA_SAMPLE_FLOAT32LE */, rate: OUT_RATE, channels: 2 };
    let bytes_40ms = OUT_RATE * 8 * 40 / 1000;
    let attr = BufferAttr { maxlength: u32::MAX, tlength: bytes_40ms, prebuf: u32::MAX, minreq: u32::MAX, fragsize: u32::MAX };
    let mut err: c_int = 0;
    let s = unsafe { new(std::ptr::null(), c"firefly".as_ptr(), 1, std::ptr::null(), c"game".as_ptr(), &spec, std::ptr::null(), &attr, &mut err) };
    if s.is_null() {
        return Err(());
    }
    let mut buf = vec![0f32; CHUNK * 2];
    loop {
        mix_chunk(&mut buf);
        if unsafe { write(s, buf.as_ptr() as *const c_void, buf.len() * 4, &mut err) } < 0 {
            return Err(());
        }
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn alsa_loop() -> Result<(), ()> {
    use std::os::raw::{c_char, c_int, c_long, c_uint, c_ulong, c_void};
    type Open = unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
    type SetParams = unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
    type Writei = unsafe extern "C" fn(*mut c_void, *const c_void, c_ulong) -> c_long;
    type Recover = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
    let lib = unsafe { libloading::Library::new("libasound.so.2") }.map_err(|_| ())?;
    let open: libloading::Symbol<Open> = unsafe { lib.get(b"snd_pcm_open\0") }.map_err(|_| ())?;
    let set: libloading::Symbol<SetParams> = unsafe { lib.get(b"snd_pcm_set_params\0") }.map_err(|_| ())?;
    let writei: libloading::Symbol<Writei> = unsafe { lib.get(b"snd_pcm_writei\0") }.map_err(|_| ())?;
    let recover: libloading::Symbol<Recover> = unsafe { lib.get(b"snd_pcm_recover\0") }.map_err(|_| ())?;
    // keep ALSA quiet when there is no sound card (it prints to stderr by default)
    extern "C" fn quiet(_: *const c_char, _: c_int, _: *const c_char, _: c_int, _: *const c_char) {}
    type SetHandler = unsafe extern "C" fn(Option<extern "C" fn(*const c_char, c_int, *const c_char, c_int, *const c_char)>) -> c_int;
    if let Ok(h) = unsafe { lib.get::<SetHandler>(b"snd_lib_error_set_handler\0") } {
        unsafe { h(Some(quiet)) };
    }
    let mut pcm: *mut c_void = std::ptr::null_mut();
    if unsafe { open(&mut pcm, c"default".as_ptr(), 0, 0) } < 0 || pcm.is_null() {
        return Err(());
    }
    // SND_PCM_FORMAT_FLOAT_LE = 14, SND_PCM_ACCESS_RW_INTERLEAVED = 3, 40 ms latency
    if unsafe { set(pcm, 14, 3, 2, OUT_RATE, 1, 40_000) } < 0 {
        return Err(());
    }
    let mut buf = vec![0f32; CHUNK * 2];
    loop {
        mix_chunk(&mut buf);
        let mut off = 0usize;
        while off < CHUNK {
            let n = unsafe { writei(pcm, buf[off * 2..].as_ptr() as *const c_void, (CHUNK - off) as c_ulong) };
            if n < 0 {
                if unsafe { recover(pcm, n as c_int, 1) } < 0 {
                    return Err(());
                }
            } else {
                off += n as usize;
            }
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn device_loop() {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let Some(dev) = host.default_output_device() else { return };
    let cfg = cpal::StreamConfig { channels: 2, sample_rate: cpal::SampleRate(OUT_RATE), buffer_size: cpal::BufferSize::Default };
    let mut tmp: Vec<f32> = Vec::new();
    let stream = dev.build_output_stream(
        &cfg,
        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            tmp.resize(data.len(), 0.0);
            mix_chunk(&mut tmp);
            data.copy_from_slice(&tmp);
        },
        |_e| {},
        None,
    );
    let Ok(stream) = stream else { return };
    if stream.play().is_err() {
        return;
    }
    // the stream lives as long as this thread
    loop {
        std::thread::park();
    }
}

#[cfg(not(any(windows, target_os = "macos", all(unix, not(any(target_os = "ios", target_os = "android"))))))]
fn device_loop() {}
